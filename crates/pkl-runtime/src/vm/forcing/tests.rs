//! Ownership and scheduler assertions; raw compatibility is checked against Java.
use super::*;
use crate::host::{HostPoll, HostSession};
use crate::parser::parse_module;
use crate::resolver::resolve_module;

fn program(source: &str) -> Arc<Program> {
    compile_module(&resolve_module(&parse_module(source).unwrap()).unwrap()).unwrap()
}
fn event(vm: &mut Vm) -> VmPoll {
    for _ in 0..200_000 {
        match vm.poll(1) {
            VmPoll::Yielded => {
                vm.collect(&[]);
            }
            event => return event,
        }
    }
    panic!("VM did not settle")
}
fn ready(vm: &mut Vm) -> Result<Value, RuntimeError> {
    match event(vm) {
        VmPoll::Ready(result) => result,
        event => panic!("unexpected {event:?}"),
    }
}
fn read(vm: &mut Vm) -> u64 {
    match event(vm) {
        VmPoll::Pending(request) => request.id,
        event => panic!("unexpected {event:?}"),
    }
}
fn setup(source: &str) -> (Vm, Value) {
    let p = program(source);
    let entry = p.entry;
    let mut vm = Vm::new(p);
    vm.start(entry, vec![]).unwrap();
    let module = ready(&mut vm).unwrap();
    (vm, module)
}
fn member(vm: &mut Vm, object: &Value, name: &str) -> Result<Value, RuntimeError> {
    vm.start_member(object.as_object().unwrap(), name).unwrap();
    ready(vm)
}
fn callback_program(source: &str, names: &[&str]) -> (Arc<Program>, Vec<usize>) {
    let mut p = (*program(source)).clone();
    let entries = names
        .iter()
        .map(|name| {
            let entry = p.blocks.len();
            p.blocks.push(vec![
                Instruction::Input(0),
                Instruction::GetMember((*name).into()),
                Instruction::Return,
            ]);
            entry
        })
        .collect();
    (Arc::new(p), entries)
}

#[test]
fn reentrant_partial_string_and_callback_undefined_keep_outer_force_alive() {
    let (p, entries) = callback_program(
        r#"
class Required { missing: Int }
required = new Required {}
obj = new Dynamic { x = read("mem:outer"); y = 2 }
first = obj.toString()
second = obj.toString()
callback = obj.toString()
missing = required.missing
"#,
        &["callback", "missing"],
    );
    let entry = p.entry;
    let mut vm = Vm::new(p);
    vm.start(entry, vec![]).unwrap();
    let module = ready(&mut vm).unwrap();
    vm.start_member(module.as_object().unwrap(), "first")
        .unwrap();
    let request = read(&mut vm);
    vm.reenter(request, entries[1], vec![module.clone()])
        .unwrap();
    assert!(ready(&mut vm).unwrap_err().undefined_value);
    vm.finish_reentry();
    vm.reenter(request, entries[0], vec![module.clone()])
        .unwrap();
    assert_eq!(
        ready(&mut vm),
        Ok(Value::string("new Dynamic { x = ?; y = ? }"))
    );
    vm.finish_reentry();
    vm.collect(&[]);
    vm.resume(request, Ok(Value::string("read"))).unwrap();
    assert_eq!(
        ready(&mut vm),
        Ok(Value::string("new Dynamic { x = \"read\"; y = 2 }"))
    );
    assert_eq!(
        member(&mut vm, &module, "second"),
        Ok(Value::string("new Dynamic { x = \"read\"; y = 2 }"))
    );
    vm.close();
    assert_eq!(vm.heap_stats().slots, 0);
}

#[test]
fn undefined_success_survives_parent_failure_and_direct_reads_still_fail() {
    let (mut vm, module) = setup(
        r#"
class Required { missing: Int }
required = new Required {}
child = new Dynamic { x = if (read("mem:child") == "go") required.missing else 0 }
obj = new Dynamic { nested = List(child); bad = throw("later") }
first = obj.toString()
second = obj.toString()
childString = child.toString()
"#,
    );
    vm.start_member(module.as_object().unwrap(), "first")
        .unwrap();
    let request = read(&mut vm);
    vm.resume(request, Ok(Value::string("go"))).unwrap();
    assert_eq!(ready(&mut vm).unwrap_err().message, "later");
    let child = member(&mut vm, &module, "child").unwrap();
    let obj = member(&mut vm, &module, "obj").unwrap();
    // Pkl 0.33.0 (#1790): force(allowUndefinedValues = true) must not leave `forced = true`
    // when any member threw VmUndefinedValueException, so forcing `child` directly re-evaluates `x`.
    assert!(!vm.heap.get(child.as_object().unwrap()).unwrap().forced);
    assert!(!vm.heap.get(obj.as_object().unwrap()).unwrap().forced);
    assert_eq!(
        member(&mut vm, &module, "second").unwrap_err().message,
        "later"
    );
    vm.start_member(module.as_object().unwrap(), "childString")
        .unwrap();
    let req3 = read(&mut vm);
    vm.resume(req3, Ok(Value::string("go"))).unwrap();
    assert_eq!(ready(&mut vm), Ok(Value::string("new Dynamic { x = ? }")));
    vm.start_member(child.as_object().unwrap(), "x").unwrap();
    let retry = read(&mut vm);
    vm.resume(retry, Ok(Value::string("go"))).unwrap();
    assert!(ready(&mut vm).unwrap_err().undefined_value);
    assert!(!vm.heap.get(child.as_object().unwrap()).unwrap().forced);
    vm.close();
}

#[test]
fn nonterminal_cancel_resets_only_unfinished_forces_in_all_contexts() {
    let (p, entries) = callback_program(
        r#"
child = new Dynamic { done = 1 }
obj = new Dynamic { child = module.child; x = read("mem:outer") }
nested = new Dynamic { x = read("mem:inner") }
first = obj.toString()
callback = nested.toString()
"#,
        &["callback"],
    );
    let entry = p.entry;
    let mut vm = Vm::new(p);
    vm.start(entry, vec![]).unwrap();
    let module = ready(&mut vm).unwrap();
    vm.start_member(module.as_object().unwrap(), "first")
        .unwrap();
    let outer = read(&mut vm);
    vm.reenter(outer, entries[0], vec![module.clone()]).unwrap();
    let inner = read(&mut vm);
    vm.cancel();
    assert_eq!(ready(&mut vm).unwrap_err().kind, ErrorKind::Cancelled);
    vm.collect(std::slice::from_ref(&module));
    for name in ["obj", "nested"] {
        let object = member(&mut vm, &module, name).unwrap();
        assert!(!vm.heap.get(object.as_object().unwrap()).unwrap().forced);
    }
    let child = member(&mut vm, &module, "child").unwrap();
    assert!(vm.heap.get(child.as_object().unwrap()).unwrap().forced);
    for request in [outer, inner] {
        assert_eq!(
            vm.resume(request, Ok(Value::Null)).unwrap_err().kind,
            ErrorKind::Host
        );
    }
    vm.start_member(module.as_object().unwrap(), "first")
        .unwrap();
    let retry = read(&mut vm);
    vm.resume(retry, Ok(Value::Int(9.into()))).unwrap();
    assert!(ready(&mut vm).is_ok());
    vm.close();
    assert_eq!(vm.heap_stats().live, 0);
}

#[test]
fn terminal_host_actions_release_pending_force_and_render_hash_roots() {
    for source in [
        "obj=new Dynamic { x=read(\"mem:outer\") }; first=obj.toString(); nested=new Dynamic { x=read(\"mem:inner\") }; callback=nested.toString()",
        "key=new Dynamic { x=read(\"mem:key\") }; obj=new Mapping { [key]=1 }; first=obj.toString(); nested=new Dynamic { x=read(\"mem:inner\") }; callback=nested.toString()",
    ] {
        for terminal in [ErrorKind::Cancelled, ErrorKind::Closed, ErrorKind::Timeout] {
            let (p, entries) = callback_program(source, &["first", "callback"]);
            let entry = p.entry;
            let mut session = HostSession::new(p);
            session.start(entry, vec![], 0, None).unwrap();
            let module = loop {
                match session.poll(0, 1) {
                    HostPoll::Ready(result) => break result.unwrap(),
                    HostPoll::Yielded => {
                        session.collect(&[]);
                    }
                    event => panic!("{event:?}"),
                }
            };
            session
                .start(entries[0], vec![module.clone()], 1, Some(10))
                .unwrap();
            let outer = loop {
                match session.poll(1, 1) {
                    HostPoll::Read { token, .. } => break token,
                    HostPoll::Yielded => {
                        session.collect(&[]);
                    }
                    event => panic!("{event:?}"),
                }
            };
            session
                .reenter(&outer, entries[1], vec![module], 2, None)
                .unwrap();
            let inner = loop {
                match session.poll(2, 1) {
                    HostPoll::Read { token, .. } => break token,
                    HostPoll::Yielded => {
                        session.collect(&[]);
                    }
                    event => panic!("{event:?}"),
                }
            };
            assert!(session.collect(&[]).live > 0);
            match terminal {
                ErrorKind::Cancelled => session.cancel(),
                ErrorKind::Closed => session.close(),
                _ => {}
            }
            assert!(
                matches!(session.poll(12,1),HostPoll::Ready(Err(error)) if error.kind==terminal)
            );
            assert_eq!(session.heap_stats().slots, 0);
            assert_eq!(
                session.drain_cancelled_reads(),
                [outer.clone(), inner.clone()]
            );
            for token in [outer, inner] {
                assert_eq!(
                    session
                        .resume(&token, Ok(Value::Null), 12)
                        .unwrap_err()
                        .kind,
                    ErrorKind::Closed
                );
            }
        }
    }
}

#[test]
fn inherited_hidden_owners_and_undefined_parent_fallback_use_receiver_cache() {
    let (mut vm, module) = setup(
        r#"
class Required { missing: Int }
open class Base { x=5 }
class Child extends Base { x=(new Required {}).missing }
open class Visible { x=1 }
class Hidden extends Visible { hidden x=2 }
child=new Child {}
cold=new Hidden {}
warm=new Hidden {}
coldString=cold.toString()
warmValue=warm.x
warmString=warm.toString()
childString=child.toString()
"#,
    );
    assert_eq!(
        member(&mut vm, &module, "childString"),
        Ok(Value::string("new #Child { x = 5 }"))
    );
    assert_eq!(
        member(&mut vm, &module, "coldString"),
        Ok(Value::string("new #Hidden { x = 1 }"))
    );
    assert_eq!(
        member(&mut vm, &module, "warmValue"),
        Ok(Value::Int(1.into()))
    );
    assert_eq!(
        member(&mut vm, &module, "warmString"),
        Ok(Value::string("new #Hidden { x = 1 }"))
    );
    let (mut fresh, module) = setup(
        "open class Base { x=1 }; class Child extends Base { hidden x=2 }; obj=new Child {}; value=obj.x; result=obj.toString()",
    );
    assert_eq!(
        member(&mut fresh, &module, "value"),
        Ok(Value::Int(2.into()))
    );
    assert_eq!(
        member(&mut fresh, &module, "result"),
        Ok(Value::string("new #Child { x = 2 }"))
    );
}

#[test]
fn builtin_integer_alias_values_have_stable_evaluator_local_identity_and_shadowing() {
    let p = program("result=List(Int8==Int8,Int8==UInt8,Int8.toString()).toString()\nalias=Int8\n");
    let mut values = Vec::new();
    for _ in 0..2 {
        let mut vm = Vm::new(p.clone());
        vm.start(p.entry, vec![]).unwrap();
        let module = ready(&mut vm).unwrap();
        assert_eq!(
            member(&mut vm, &module, "result"),
            Ok(Value::string("List(true, false, \"Int8\")"))
        );
        values.push(member(&mut vm, &module, "alias").unwrap());
        vm.close();
    }
    assert_ne!(values[0], values[1]);
    let (mut vm, module) = setup("Int8=17\nresult=Int8\n");
    assert_eq!(
        member(&mut vm, &module, "result"),
        Ok(Value::Int(17.into()))
    );
}

#[test]
fn deep_force_and_render_are_iterative_and_render_cycles_are_bounded() {
    let stack_size = if cfg!(debug_assertions) {
        1024 * 1024
    } else {
        256 * 1024
    };
    std::thread::Builder::new()
        .stack_size(stack_size)
        .spawn(|| {
            let p = Arc::new(Program::new(vec![vec![
                Instruction::Input(0),
                Instruction::ToString,
                Instruction::Return,
            ]]));
            let mut vm = Vm::new(p);
            let mut value = Value::Int(1.into());
            for _ in 0..2000 {
                let mut object = Object::default();
                object.members.push(Member {
                    flags: 0,
                    entry: false,
                    name: "x".into(),
                    code: usize::MAX,
                    local: false,
                    method: false,
                    ty: None,
                    type_span: None,
                    constant: false,
                    fixed: false,
                });
                object.complete_cache(
                    CacheKey {
                        entry: false,
                        owner: None,
                        name: "x".into(),
                        method: false,
                    },
                    value,
                );
                value = Value::Object(vm.heap.allocate(object));
            }
            vm.start(0, vec![value]).unwrap();
            let mut yields = 0;
            let result = loop {
                match vm.poll(37) {
                    VmPoll::Ready(result) => break result,
                    VmPoll::Yielded => {
                        yields += 1;
                        if yields % 17 == 0 {
                            vm.collect(&[]);
                        }
                    }
                    event => panic!("{event:?}"),
                }
            };
            let Value::String(text) = result.unwrap() else {
                panic!("string")
            };
            assert!(text.as_str().unwrap().starts_with("new Dynamic { x { x {"));
            vm.close();
            assert_eq!(vm.heap_stats().slots, 0);
        })
        .unwrap()
        .join()
        .unwrap();
    let (mut vm, module) = setup("obj=new Dynamic { x=module.obj }\nresult=obj.toString()\n");
    assert_eq!(
        member(&mut vm, &module, "result").unwrap_err().kind,
        ErrorKind::Cycle
    );
    let obj = member(&mut vm, &module, "obj").unwrap();
    assert!(vm.heap.get(obj.as_object().unwrap()).unwrap().forced);
    vm.close();
}

#[test]
fn interpolation_dispatches_typed_override_without_forcing_unrelated_members() {
    let (mut vm, module) = setup(
        r#"
class C {
  bad = throw("unforced")
  function toString(): String = "custom"
}
obj = new C {}
result = "value=\(obj)"
direct = obj.toString()
"#,
    );
    assert_eq!(
        member(&mut vm, &module, "result").unwrap(),
        Value::string("value=custom")
    );
    assert_eq!(
        member(&mut vm, &module, "direct").unwrap(),
        Value::string("custom")
    );
    let obj = member(&mut vm, &module, "obj").unwrap();
    assert!(!vm.heap.get(obj.as_object().unwrap()).unwrap().forced);
    assert_eq!(
        member(&mut vm, &obj, "bad").unwrap_err().message,
        "unforced"
    );
}

#[test]
fn inherited_object_entry_keys_compare_before_ancestor_reads_and_render_at_parent_position() {
    let (mut vm, module) = setup(
        r#"
k1 = new Dynamic { x = 1 }
k2 = new Dynamic { x = 1 }
k3 = new Dynamic { y = 0 }
base = new Mapping { [k1] = throw("overridden") }
obj = (base) { [k2] = "child"; [k3] = "collision" }
result = obj.toString()
"#,
    );
    assert_eq!(
        member(&mut vm, &module, "result").unwrap(),
        Value::string(
            "new Mapping { [new Dynamic { x = 1 }] = \"child\"; [new Dynamic { y = 0 }] = \"collision\" }"
        )
    );
}

#[test]
fn internal_declaration_bits_preserve_modifier_arithmetic() {
    // Pinned modifier arithmetic carries repeated CONST into IMPORT, CLASS,
    // then TYPE_ALIAS. Pkl 0.33.2 omits all three from rendering.
    for (count, expected) in [
        (1, "new #C { x = 1 }"),
        (2, "new #C {}"),
        (3, "new #C {}"),
        (4, "new #C {}"),
        (8, "new #C {}"),
    ] {
        let source = format!(
            "class C {{ {}x = 1 }}\nresult = new C {{}}.toString()",
            "const ".repeat(count)
        );
        let (mut vm, module) = setup(&source);
        assert_eq!(
            member(&mut vm, &module, "result").unwrap(),
            Value::string(expected)
        );
    }
}

#[test]
fn nested_callback_errors_keep_source_boundaries_and_do_not_unwind_waiting_contexts() {
    let (p, entries) = callback_program(
        r#"
obj = new Dynamic { x = read("mem:outer") }
obj2 = new Dynamic { x = read("mem:inner") }
first = obj.x
second = obj2.x
failure = throw("nested")
"#,
        &["first", "second", "failure"],
    );
    let mut p = (*p).clone();
    for (&entry, name) in entries.iter().zip(["first", "second", "failure"]) {
        p.metadata
            .resize_with(p.blocks.len(), BlockMetadata::default);
        p.metadata[entry] = BlockMetadata {
            source: Some(Arc::new(crate::value::RuntimeSource {
                text: name.into(),
                uri: "repl:text".into(),
                module_name: "".into(),
            })),
            spans: vec![None, Some(Span::new(0, name.len())), None],
            ..BlockMetadata::default()
        };
    }
    let entry = p.entry;
    let mut vm = Vm::new(Arc::new(p));
    vm.start(entry, vec![]).unwrap();
    let module = ready(&mut vm).unwrap();
    vm.start(entries[0], vec![module.clone()]).unwrap();
    let outer = read(&mut vm);
    vm.reenter(outer, entries[1], vec![module.clone()]).unwrap();
    let inner = read(&mut vm);
    vm.reenter(inner, entries[2], vec![module.clone()]).unwrap();
    let error = ready(&mut vm).unwrap_err();
    let names: Vec<_> = error
        .frames
        .iter()
        .map(|frame| {
            frame.source.as_ref().map_or_else(
                || frame.member.to_java_utf8(),
                |source| {
                    format!(
                        "{}:{}",
                        source.uri,
                        source.text.original().as_str().expect("scalar test source")
                    )
                },
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            "#failure",
            "repl:text:failure",
            "#second",
            "repl:text:second",
            "#first",
            "repl:text:first"
        ]
    );
    vm.finish_reentry();
    vm.collect(std::slice::from_ref(&module));
    assert!(matches!(vm.poll(1), VmPoll::Pending(request) if request.id == inner));
    vm.resume(inner, Ok(Value::string("inner"))).unwrap();
    assert_eq!(ready(&mut vm), Ok(Value::string("inner")));
    vm.finish_reentry();
    assert!(matches!(vm.poll(1), VmPoll::Pending(request) if request.id == outer));
    vm.resume(outer, Ok(Value::string("outer"))).unwrap();
    assert_eq!(ready(&mut vm), Ok(Value::string("outer")));
    vm.start(entries[2], vec![module]).unwrap();
    let later = ready(&mut vm).unwrap_err();
    assert_eq!(later.frames.len(), 2);
    assert_eq!(later.frames[0].member.to_java_utf8(), "#failure");
    vm.close();
    assert_eq!(vm.heap_stats().slots, 0);
}

#[test]
fn missing_dynamic_properties_report_inherited_names_without_forcing_values() {
    let (mut vm, module) = setup(
        r#"
base = new Dynamic { inherited = read("mem:must-remain-lazy") }
obj = (base) { local secret = 1; authored = 2 }
result = obj.absent
"#,
    );
    let error = member(&mut vm, &module, "result").unwrap_err();
    assert_eq!(
        error.message,
        "Cannot find property `absent` in object of type `Dynamic`."
    );
    assert_eq!(
        error.hint.as_ref().and_then(|text| text.as_str()),
        Some("Available properties:\nauthored\ndefault\ninherited")
    );
    let obj = member(&mut vm, &module, "obj").unwrap();
    assert!(!vm.heap.get(obj.as_object().unwrap()).unwrap().forced);
}

#[test]
fn failed_output_shallow_force_clears_reentrant_deep_mark_but_keeps_child_cache() {
    let (p, entries) = callback_program(
        r#"
obj = new Dynamic { x = read("life:outer"); nested = new Dynamic { y = 7 } }
callback = obj.toString()
output { value = obj }
"#,
        &["callback"],
    );
    let entry = p.entry;
    let mut vm = Vm::new(p);
    vm.start(entry, vec![]).unwrap();
    let module = ready(&mut vm).unwrap();
    let object = member(&mut vm, &module, "obj").unwrap();
    let output = member(&mut vm, &module, "output").unwrap();
    vm.start_member(output.as_object().unwrap(), "bytes")
        .unwrap();
    let format = read(&mut vm);
    vm.resume(format, Ok(Value::Null)).unwrap();
    let outer = read(&mut vm);
    vm.reenter(outer, entries[0], vec![module.clone()]).unwrap();
    let inner = read(&mut vm);
    vm.resume(inner, Ok(Value::string("inner"))).unwrap();
    assert!(matches!(ready(&mut vm), Ok(Value::String(_))));
    vm.finish_reentry();
    let object_id = object.as_object().unwrap();
    assert!(vm.heap.get(object_id).unwrap().forced);
    vm.resume(
        outer,
        Err(RuntimeError::new(ErrorKind::Unsupported, "reader failure")),
    )
    .unwrap();
    assert_eq!(ready(&mut vm).unwrap_err().message, "reader failure");
    assert!(!vm.heap.get(object_id).unwrap().forced);
    let child = member(&mut vm, &object, "nested")
        .unwrap()
        .as_object()
        .unwrap();
    assert!(vm.heap.get(child).unwrap().forced);
    assert_eq!(member(&mut vm, &object, "x"), Ok(Value::string("inner")));
    // Retry consumes successful callback caches without issuing a new read.
    assert_eq!(
        member(&mut vm, &output, "bytes"),
        Ok(Value::Bytes(
            Arc::<[u8]>::from(b"x = \"inner\"\nnested {\n  y = 7\n}\n".as_slice()).into()
        ))
    );
    assert!(!vm.heap.get(object_id).unwrap().forced);
    vm.close();
    assert_eq!(vm.heap_stats().slots, 0);
}

#[test]
fn map_deep_force_follows_hash_trie_order_key_before_value() {
    let source = r#"
local m1 = Map(
  "Function", new Dynamic { a = trace("A") },
  "Function0", new Dynamic { a = trace("B") },
  "Function1", new Dynamic { a = trace("C") }
)
deq = new Dynamic { x = m1 } == new Dynamic { x = m1 }
renderJson = new JsonRenderer {}.renderValue(Map("z", new Dynamic { v = 1 }, "a", new Dynamic { v = 2 }))
throwZa = (new Dynamic { m = Map("z", new Dynamic { v = throw("z") }, "a", new Dynamic { v = throw("a") }) }).toString()
throwCollide = (new Dynamic { m = Map("FB", new Dynamic { v = throw("FB") }, "Ea", new Dynamic { v = throw("Ea") }) }).toString()
throwSet = (new Dynamic { s = Set(new Dynamic { v = trace("sz"); k = 1 }, new Dynamic { v = trace("sa"); k = 2 }) }).toString()
unforcedKey = new Dynamic { k = throw("key-first") }
unforcedVal = new Dynamic { v = throw("val-second") }
"#;
    let parsed = parse_module(source).unwrap();
    let p = compile_module(&resolve_module(&parsed).unwrap()).unwrap();
    let entry = p.entry;
    let mut vm = Vm::with_context(
        p,
        EvaluationContext {
            primary_source: Some(Arc::new(crate::value::RuntimeSource {
                text: parsed.source.clone(),
                uri: "file:///map-force-order.pkl".into(),
                module_name: "main".into(),
            })),
            ..Default::default()
        },
    );
    vm.start(entry, vec![]).unwrap();
    let module = ready(&mut vm).unwrap();
    assert_eq!(member(&mut vm, &module, "deq"), Ok(Value::Bool(true)));
    let logs = String::from_utf16(&vm.log_buffer).unwrap();
    let lines: Vec<_> = logs.lines().collect();
    assert_eq!(lines.len(), 3, "unexpected trace lines: {lines:?}");
    assert!(lines[0].contains("\"B\"") && lines[1].contains("\"A\"") && lines[2].contains("\"C\""));

    assert_eq!(
        member(&mut vm, &module, "renderJson"),
        Ok(Value::string(
            "{\n  \"z\": {\n    \"v\": 1\n  },\n  \"a\": {\n    \"v\": 2\n  }\n}"
        ))
    );
    assert_eq!(
        member(&mut vm, &module, "throwZa").unwrap_err().message,
        "a"
    );
    assert_eq!(
        member(&mut vm, &module, "throwCollide")
            .unwrap_err()
            .message,
        "FB"
    );
    vm.log_buffer.clear();
    assert!(member(&mut vm, &module, "throwSet").is_ok());
    let set_logs = String::from_utf16(&vm.log_buffer).unwrap();
    let set_lines: Vec<_> = set_logs.lines().collect();
    assert!(set_lines[0].contains("\"sz\"") && set_lines[1].contains("\"sa\""));

    // Verify key-before-value task ordering when a Map slot holds an unforced key and value.
    let k = member(&mut vm, &module, "unforcedKey").unwrap();
    let v = member(&mut vm, &module, "unforcedVal").unwrap();
    let mut map_index = crate::strict_map::MapIndex::default();
    map_index
        .insert_map_entry(Some(7), k, v, |_| Ok::<_, RuntimeError>(Some(7)))
        .unwrap();
    let map_id = vm.heap.allocate(Object {
        collection_kind: CollectionKind::Map,
        length: 1,
        has_object_collection_key: true,
        map_index: Some(Box::new(map_index)),
        ..Default::default()
    });
    let env = vm
        .heap
        .get(module.as_object().unwrap())
        .unwrap()
        .environment
        .clone();
    let root_frame = vm.alloc_frame(usize::MAX, 0, vm.stack.len(), env);
    vm.frames.push(root_frame);
    vm.state = State::Running;
    vm.force_value_frame(Value::Object(map_id)).unwrap();
    assert_eq!(ready(&mut vm).unwrap_err().message, "key-first");

    vm.close();
    assert_eq!(vm.heap_stats().slots, 0);
}

#[test]
fn fifth_property_sync_rehash_preserves_order_guards_and_gc_resume() {
    let source = r#"
open class BaseSix {
  Aa: Int(isPositive)
  BB: Int(isPositive)
  c: Int(isPositive)
  d: Int(isPositive)
  e: Int(isPositive)
  f: Int(this > 10)
}
class SubSix extends BaseSix {
  g: String = "tail"
}
obj = new SubSix { Aa = 1; BB = 2; c = 3; d = 4; e = 5; f = throw("sixth-throw") }
badConstraint = new SubSix { Aa = 1; BB = 2; c = 3; d = 4; e = 5; f = 7 }
resumable = new SubSix { Aa = 1; BB = 2; c = 3; d = 4; e = 5; f = 20; g = read("mem:seventh") }
renderResumable = resumable.toString()
"#;
    let parsed = parse_module(source).unwrap();
    let p = compile_module(&resolve_module(&parsed).unwrap()).unwrap();
    let entry = p.entry;
    let mut vm = Vm::with_context(
        p,
        EvaluationContext {
            primary_source: Some(Arc::new(crate::value::RuntimeSource {
                text: parsed.source.clone(),
                uri: "file:///fifth-prop-rehash.pkl".into(),
                module_name: "main".into(),
            })),
            ..Default::default()
        },
    );
    vm.start(entry, vec![]).unwrap();
    let module = ready(&mut vm).unwrap();
    let object = member(&mut vm, &module, "obj").unwrap();
    let id = object.as_object().unwrap();
    for key in ["d", "BB", "c", "Aa"] {
        member(&mut vm, &object, key).unwrap();
    }
    let fifth = vm
        .heap
        .get(id)
        .unwrap()
        .members
        .iter()
        .find(|m| m.name == "e")
        .unwrap()
        .clone();

    // Profiling, active trackers, object-key flags, and incomplete rehashes refuse the fast path.
    vm.set_profiling_enabled(true);
    assert_eq!(
        vm.try_force_trivial_property_sync(id, id, &fifth).unwrap(),
        None
    );
    vm.set_profiling_enabled(false);
    vm.active_type_trackers = 1;
    assert_eq!(
        vm.try_force_trivial_property_sync(id, id, &fifth).unwrap(),
        None
    );
    vm.active_type_trackers = 0;
    vm.heap.get_mut(id).unwrap().has_object_collection_key = true;
    assert_eq!(
        vm.try_force_trivial_property_sync(id, id, &fifth).unwrap(),
        None
    );
    vm.heap.get_mut(id).unwrap().has_object_collection_key = false;
    let saved_index = vm.heap.get(id).unwrap().cache_index.clone();
    vm.heap.get_mut(id).unwrap().cache_index.start_rehash();
    assert_eq!(
        vm.try_force_trivial_property_sync(id, id, &fifth).unwrap(),
        None
    );
    vm.heap.get_mut(id).unwrap().cache_index = saved_index;

    assert_eq!(
        vm.try_force_trivial_property_sync(id, id, &fifth).unwrap(),
        Some(Value::Int(5.into()))
    );
    assert!(vm.heap.get(id).unwrap().cache_index.has_hash());
    for (key, value) in [("Aa", 1), ("BB", 2), ("c", 3), ("d", 4), ("e", 5)] {
        assert_eq!(member(&mut vm, &object, key), Ok(Value::Int(value.into())));
    }
    // Sixth property still throws in declaration order, and inherited constraint still fails.
    assert_eq!(
        member(&mut vm, &object, "f").unwrap_err().message,
        "sixth-throw"
    );
    let bad = member(&mut vm, &module, "badConstraint").unwrap();
    let cerr = member(&mut vm, &bad, "f").unwrap_err();
    assert_eq!(cerr.kind, ErrorKind::Type);
    assert_eq!(cerr.message, "Type constraint violated.");

    // Deep-forcing `resumable` sync-rehashes on `e` (5th), sync-forces `f` (6th),
    // suspends on `g` (`read("mem:seventh")`), survives GC, and resumes cleanly.
    vm.start_member(module.as_object().unwrap(), "renderResumable")
        .unwrap();
    let req = read(&mut vm);
    vm.collect(std::slice::from_ref(&module));
    vm.resume(req, Ok(Value::string("resumed-ok"))).unwrap();
    let rendered = ready(&mut vm).unwrap();
    let Value::String(s) = rendered else {
        panic!("expected string");
    };
    assert!(s.as_str().unwrap().contains("resumed-ok"));

    // Real replacement write on a 5-slot colliding cache index retains original slot and chain order.
    let probe_obj = vm.heap.allocate(Object::default());
    for (name, val) in [("a", 1), ("b", 2), ("c", 3), ("Aa", 4), ("BB", 5)] {
        vm.complete_cache_probe(
            probe_obj,
            CacheKey {
                entry: false,
                owner: None,
                name: name.into(),
                method: false,
            },
            Value::Int(val.into()),
            None,
        )
        .unwrap();
    }
    vm.complete_cache_probe(
        probe_obj,
        CacheKey {
            entry: false,
            owner: None,
            name: "Aa".into(),
            method: false,
        },
        Value::Int(40.into()),
        None,
    )
    .unwrap();
    let pob = vm.heap.get(probe_obj).unwrap();
    assert_eq!(pob.cache_slots.len(), 5);
    assert_eq!(pob.cache_index.len(), 5);
    assert_eq!(pob.cache_index.candidates(Some(2112)), vec![4, 3]);
    assert_eq!(pob.cache_slots[3].value, Value::Int(40.into()));
    assert_eq!(pob.cache_slots[4].value, Value::Int(5.into()));

    vm.close();
    assert_eq!(vm.heap_stats().slots, 0);
}

#[test]
fn dense_list_every_fast_steps_match_slow_poll_budgets_across_modes() {
    let source = r#"
local items = List(10, 20, 30)
local lookup = Map(10, true, 20, true, 30, true)
function checkAll(xs: List<Int>): Boolean = xs.every((x) -> lookup.containsKey(x))
warm = checkAll(items)
allTrue = checkAll(items)
shortFalse = items.every((x) -> if (x == 30) throw("must-not-run") else x < 15)
emptyTrue = List().every((x) -> throw("empty"))
badType = List(1).every((x) -> (x as Any))
okConstraint: List<Int>(this.every((x) -> x > 0)) = items
badConstraint: List<Int>(this.every((x) -> x < 25)) = items
"#;
    let parsed = parse_module(source).unwrap();
    let authored = Arc::new(crate::value::RuntimeSource {
        text: parsed.source.clone(),
        uri: "file:///dense-list-every.pkl".into(),
        module_name: "main".into(),
    });
    let mut program =
        compile_module_with_power_assertions(&resolve_module(&parsed).unwrap()).unwrap();
    let unit = program.metadata[program.entry].unit;
    for meta in Arc::make_mut(&mut program).metadata.iter_mut() {
        if meta.unit == unit {
            meta.source = Some(authored.clone());
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum PollKind {
        Yielded,
        Pending(usize),
        ReadyOk(Option<bool>),
        ReadyErr(ErrorKind, PklString),
    }
    let snap = |vm: &Vm, poll: &VmPoll| {
        let kind = match poll {
            VmPoll::Yielded => PollKind::Yielded,
            VmPoll::Ready(Ok(Value::Bool(b))) => PollKind::ReadyOk(Some(*b)),
            VmPoll::Ready(Ok(_)) => PollKind::ReadyOk(None),
            VmPoll::Ready(Err(e)) => PollKind::ReadyErr(e.kind, e.message.clone()),
            _ => PollKind::Pending(vm.pending_requests().len()),
        };
        let loc = vm.frames.last().map(|f| (f.block, f.pc));
        (
            kind,
            vm.instructions,
            loc,
            vm.frames.len(),
            vm.stack.len(),
            vm.pending_requests().len(),
        )
    };

    // Sanity check empty list short-circuit and non-Boolean predicate TypeError.
    {
        let mut vm = Vm::new(program.clone());
        vm.start(program.entry, vec![]).unwrap();
        let module = ready(&mut vm).unwrap();
        assert_eq!(member(&mut vm, &module, "emptyTrue"), Ok(Value::Bool(true)));
        assert_eq!(
            member(&mut vm, &module, "shortFalse"),
            Ok(Value::Bool(false))
        );
        assert_eq!(
            member(&mut vm, &module, "badType").unwrap_err().kind,
            ErrorKind::Type
        );
    }

    #[derive(Clone, Copy, Debug)]
    enum StopAt {
        GetMethodEvery,
        BeginEvery,
        TransformNext,
        AcceptTrue,
        AcceptFalse,
        EndEvery,
    }

    for stop in [
        StopAt::GetMethodEvery,
        StopAt::BeginEvery,
        StopAt::TransformNext,
        StopAt::AcceptTrue,
        StopAt::AcceptFalse,
        StopAt::EndEvery,
    ] {
        for mode in ["inactive", "constraint", "fact", "profiling"] {
            if matches!(stop, StopAt::EndEvery) && mode == "constraint" {
                // `badConstraint` fails on the first element (`10 > 25` is false), so it hits AcceptFalse rather than EndEvery.
                continue;
            }
            if matches!(stop, StopAt::AcceptFalse) && mode != "constraint" && mode != "inactive" {
                // Still test AcceptFalse across all 4 modes using `shortFalse`!
            }
            for budget in 1..=12usize {
                let make_vm = || {
                    let mut vm = Vm::with_context(
                        program.clone(),
                        EvaluationContext {
                            primary_source: Some(Arc::new(crate::value::RuntimeSource {
                                text: parsed.source.clone(),
                                uri: "file:///dense-list-every.pkl".into(),
                                module_name: "main".into(),
                            })),
                            ..Default::default()
                        },
                    );
                    vm.power_assertions = true;
                    vm.start(program.entry, vec![]).unwrap();
                    let module = ready(&mut vm).unwrap();
                    member(&mut vm, &module, "warm").unwrap();
                    if mode == "constraint" {
                        member(&mut vm, &module, "okConstraint").unwrap();
                    }
                    let target_prop = if mode == "constraint" {
                        "badConstraint"
                    } else if matches!(stop, StopAt::AcceptFalse) {
                        "shortFalse"
                    } else {
                        "allTrue"
                    };
                    if mode == "profiling" {
                        vm.set_profiling_enabled(true);
                    }
                    if mode == "fact" {
                        vm.fact_tracker = Some((
                            "file:///dense-list-every.pkl".into(),
                            Span::new(0, source.len()),
                            BTreeMap::new(),
                        ));
                        vm.recompute_active_type_trackers();
                        assert_eq!(vm.active_type_trackers, 1);
                    }
                    vm.start_member(module.as_object().unwrap(), target_prop)
                        .unwrap();
                    while !vm.frames.last().is_some_and(|f| {
                        if mode == "constraint" && vm.active_type_trackers == 0 {
                            return false;
                        }
                        let Some(ins) = vm.program.blocks.get(f.block).and_then(|b| b.get(f.pc))
                        else {
                            return false;
                        };
                        match stop {
                            StopAt::GetMethodEvery => {
                                matches!(ins, Instruction::GetMethod(m) if m == "every")
                            }
                            StopAt::BeginEvery => matches!(ins, Instruction::BeginCollectionEvery),
                            StopAt::TransformNext => {
                                matches!(ins, Instruction::CollectionTransformNext { .. })
                            }
                            StopAt::AcceptTrue => {
                                matches!(ins, Instruction::CollectionEveryAccept { .. })
                                    && matches!(vm.stack.last(), Some(Value::Bool(true)))
                            }
                            StopAt::AcceptFalse => {
                                matches!(ins, Instruction::CollectionEveryAccept { .. })
                                    && matches!(vm.stack.last(), Some(Value::Bool(false)))
                            }
                            StopAt::EndEvery => matches!(ins, Instruction::EndCollectionEvery),
                        }
                    }) {
                        assert!(matches!(vm.poll(1), VmPoll::Yielded));
                    }
                    (vm, module)
                };

                let (mut cand, _m1) = make_vm();
                let (mut slow_ref, _m2) = make_vm();

                // Verify candidate executes the target instruction inside `poll_fast_run` in inactive mode.
                if mode == "inactive" && budget == 1 {
                    let fast_steps = cand.poll_fast_run(1);
                    assert_eq!(
                        fast_steps, 1,
                        "expected poll_fast_run to handle {stop:?} directly"
                    );
                    let cand_poll = VmPoll::Yielded;
                    slow_ref.instructions += 1;
                    slow_ref.step_budget = 0;
                    if let Err(e) = slow_ref.step() {
                        slow_ref.fail(e);
                    }
                    let slow_poll = match &slow_ref.state {
                        State::Finished(res) => VmPoll::Ready(res.clone()),
                        _ => VmPoll::Yielded,
                    };
                    assert_eq!(
                        snap(&cand, &cand_poll),
                        snap(&slow_ref, &slow_poll),
                        "mismatch at budget=1 for {stop:?} mode={mode}"
                    );
                    continue;
                }

                let cand_poll = cand.poll(budget);

                // Slow reference forces the changed instruction through `Vm::step()`,
                // then delegates any remaining budget to `Vm::poll`.
                slow_ref.instructions += 1;
                slow_ref.step_budget = budget - 1;
                if let Err(e) = slow_ref.step() {
                    slow_ref.fail(e);
                }
                let rem = std::mem::take(&mut slow_ref.step_budget);
                let slow_poll = if rem > 0 && matches!(slow_ref.state, State::Running) {
                    slow_ref.poll(rem)
                } else {
                    match &slow_ref.state {
                        State::Waiting(req) => req.poll(),
                        State::Finished(res) => VmPoll::Ready(res.clone()),
                        _ => VmPoll::Yielded,
                    }
                };

                assert_eq!(
                    snap(&cand, &cand_poll),
                    snap(&slow_ref, &slow_poll),
                    "mismatch for {stop:?} mode={mode} budget={budget}"
                );
                if mode == "fact" {
                    let _ = ready(&mut cand);
                    let _ = ready(&mut slow_ref);
                    let cand_trace = cand.finish_fact_trace();
                    let slow_trace = slow_ref.finish_fact_trace();
                    assert!(
                        !cand_trace.is_empty(),
                        "expected non-empty fact observations for {stop:?} budget={budget}"
                    );
                    assert_eq!(cand_trace, slow_trace);
                }
            }
        }
    }
}
