//! Identity/ownership checks; public Java string observations are separate.
use super::*;

fn settle(vm: &mut Vm, roots: &[Value]) -> Value {
    for _ in 0..100_000 {
        vm.collect(roots);
        match vm.poll(1) {
            VmPoll::Yielded => {}
            VmPoll::Ready(value) => return value.unwrap(),
            event => panic!("unexpected identity event: {event:?}"),
        }
    }
    panic!("amendment identity poll bound")
}

#[test]
fn zero_member_amendments_preserve_parent_and_class_empty_identity() {
    // EmptyObjectLiteralNode and GeneratorObjectLiteralNode return the input
    // object or the class's canonical empty/prototype. This tests handles,
    // which evaluateExpressionString cannot expose.
    let source = r#"
class Box { value = 1 }
box = new Box { value = 2 }
boxEmpty = (box) {}
boxZero = (box) { when (false) { value = throw("unused") } }
classEmpty = (Box) {}
classZero = (Box) { for (x in List()) { [x] = x } }
dynamicEmpty = (Dynamic) {}
dynamicZero = (Dynamic) { when (false) { value = 2 } }
dynamicAgain = (dynamicEmpty) { ...new Dynamic {} }
listingEmpty = (Listing) {}
listingZero = (Listing) { for (x in List()) { x } }
listingAgain = (listingEmpty) { when (false) { 1 } }
mappingEmpty = (Mapping) {}
mappingZero = (Mapping) { when (false) { ["key"] = 1 } }
mappingAgain = (mappingEmpty) { ...new Mapping {} }
"#;
    let parsed = crate::parser::parse_module(source).unwrap();
    let program = compile_module(&crate::resolver::resolve_module(&parsed).unwrap()).unwrap();
    let mut vm = Vm::new(program.clone());
    vm.start(program.entry, vec![]).unwrap();
    let module = settle(&mut vm, &[]);
    let id = module.as_object().unwrap();
    let mut values = BTreeMap::new();
    for name in [
        "box",
        "boxEmpty",
        "boxZero",
        "classEmpty",
        "classZero",
        "dynamicEmpty",
        "dynamicZero",
        "dynamicAgain",
        "listingEmpty",
        "listingZero",
        "listingAgain",
        "mappingEmpty",
        "mappingZero",
        "mappingAgain",
    ] {
        vm.start_member(id, name).unwrap();
        values.insert(name, settle(&mut vm, std::slice::from_ref(&module)));
    }
    for names in [
        vec!["box", "boxEmpty", "boxZero"],
        vec!["classEmpty", "classZero"],
        vec!["dynamicEmpty", "dynamicZero", "dynamicAgain"],
        vec!["listingEmpty", "listingZero", "listingAgain"],
        vec!["mappingEmpty", "mappingZero", "mappingAgain"],
    ] {
        for name in &names[1..] {
            assert_eq!(values[names[0]], values[name]);
        }
    }
    for name in ["dynamicEmpty", "listingEmpty", "mappingEmpty"] {
        let empty = vm.heap.get(values[name].as_object().unwrap()).unwrap();
        assert!(empty.members.is_empty());
        assert!(empty.environment.scopes.is_empty());
        let prototype = vm.heap.get(empty.parent.unwrap()).unwrap();
        assert!(prototype.class_definition.is_some());
        assert_ne!(values[name].as_object().unwrap(), empty.parent.unwrap());
    }
    vm.close();
    assert_eq!(vm.collect(&[]).slots, 0);
}

#[test]
fn empty_object_cache_is_weak_and_rejects_collected_generations() {
    let parsed = crate::parser::parse_module("").unwrap();
    let program = compile_module(&crate::resolver::resolve_module(&parsed).unwrap()).unwrap();
    let mut vm = Vm::new(program);
    for kind in [
        CollectionKind::Dynamic,
        CollectionKind::Listing,
        CollectionKind::Mapping,
    ] {
        let first = vm.empty_object(kind);
        vm.collect(&[Value::Object(first)]);
        assert_eq!(first, vm.empty_object(kind));
        vm.collect(&[]);
        assert!(vm.heap.get(first).is_err());
        let second = vm.empty_object(kind);
        assert_ne!(first, second);
        assert!(vm.heap.get(second).unwrap().environment.scopes.is_empty());
    }
    vm.close();
    assert!(vm.empty_objects.iter().all(Option::is_none));
    assert_eq!(vm.collect(&[]).slots, 0);
}

#[test]
fn in_place_property_runs_respect_the_poll_budget() {
    let polls = |locals: usize| {
        let body: String = (0..locals).map(|i| format!("local p{i} = {i}; ")).collect();
        let source = format!(
            "class A {{ x: Int = 0 }}\nparent = new A {{}}\nresult = (parent) {{ {body}missing = 1 }}\n"
        );
        let parsed = crate::parser::parse_module(&source).unwrap();
        let program = compile_module(&crate::resolver::resolve_module(&parsed).unwrap()).unwrap();
        let mut vm = Vm::new(program.clone());
        vm.start(program.entry, vec![]).unwrap();
        let module = settle(&mut vm, &[]);
        vm.start_member(module.as_object().unwrap(), "result")
            .unwrap();
        for count in 1..100_000 {
            match vm.poll(1) {
                VmPoll::Yielded => {}
                VmPoll::Ready(result) => {
                    let error = result.unwrap_err();
                    assert!(error.message.contains("Cannot find property `missing`"));
                    return count;
                }
                event => panic!("unexpected event: {event:?}"),
            }
        }
        panic!("poll bound")
    };
    // Each property instruction costs one unit of a poll(1) budget.
    assert!(polls(200) >= polls(1) + 199);
}

#[test]
fn a_site_whose_recorded_parent_died_records_the_next_parent() {
    record_after_dead_parent(false);
}

#[test]
fn a_dead_parent_entry_is_replaced_at_the_shape_limit() {
    record_after_dead_parent(true);
}

fn record_after_dead_parent(at_shape_limit: bool) {
    let source = "function f(p) = (p) { x = 1 }\nfirst = f(new Dynamic { y = 0 }).x\n\
                  stable = new Dynamic { y = 1 }\nsecond = f(stable).x\n";
    let parsed = crate::parser::parse_module(source).unwrap();
    let program = compile_module(&crate::resolver::resolve_module(&parsed).unwrap()).unwrap();
    let mut vm = Vm::new(program.clone());
    vm.start(program.entry, vec![]).unwrap();
    let module = settle(&mut vm, &[]);
    let id = module.as_object().unwrap();
    // The in-place run needs a poll budget that covers it.
    let value = |vm: &mut Vm, name: &str| {
        vm.start_member(id, name).unwrap();
        match vm.poll(100_000) {
            VmPoll::Ready(value) => value.unwrap(),
            event => panic!("unexpected event: {event:?}"),
        }
    };
    value(&mut vm, "first");
    vm.collect(std::slice::from_ref(&module));
    if at_shape_limit {
        // Unrelated sites fill the table; the dead site's own entry is still replaceable.
        let parent = vm
            .object_shapes
            .values()
            .next()
            .expect("recorded site")
            .parent;
        for site in 0..4096 - vm.object_shapes.len() {
            vm.object_shapes.insert(
                (usize::MAX, site),
                ObjectShape {
                    parent,
                    end: 0,
                    members: Vec::new().into(),
                    collection_members: Vec::new(),
                },
            );
        }
    }
    let stable = value(&mut vm, "stable").as_object().unwrap();
    value(&mut vm, "second");
    assert!(
        vm.object_shapes
            .values()
            .any(|shape| shape.parent == stable)
    );
}

#[test]
fn mixed_literal_checks_all_keys_if_any_key_is_dynamic() {
    let parsed = crate::parser::parse_module(
        r#"
constant = new Dynamic { ["a"] = 1; [List(1)] = 2; 3 }.toMap().length
mixed = new Dynamic { ["a"] = 1; [Pair(1, 2)] = 2; 3 }
computed = new Dynamic { [List(1 + 2)] = 1; 3 }
"#,
    )
    .unwrap();
    let program = compile_module(&crate::resolver::resolve_module(&parsed).unwrap()).unwrap();
    let mut vm = Vm::new(program.clone());
    vm.start(program.entry, vec![]).unwrap();
    let module = settle(&mut vm, &[]);
    let id = module.as_object().unwrap();
    vm.start_member(id, "constant").unwrap();
    assert_eq!(
        settle(&mut vm, std::slice::from_ref(&module)),
        Value::Int(2.into())
    );
    for (member, ty) in [("mixed", "String"), ("computed", "List")] {
        vm.start_member(id, member).unwrap();
        let VmPoll::Ready(Err(error)) = vm.poll(10_000) else {
            panic!("expected invalid key in {member}");
        };
        assert_eq!(
            error.message,
            format!("Expected key of type `Int`, but got type `{ty}`.")
        );
    }
}

#[test]
fn instrumented_map_lookups_respect_poll_budget_and_trackers() {
    instrumented_map_lookups(false);
}

#[test]
fn profiled_instrumented_map_lookups_take_the_call_path() {
    instrumented_map_lookups(true);
}

fn instrumented_map_lookups(profiling: bool) {
    let parsed = crate::parser::parse_module(
        r#"
values = Map("a", 1, "b", 2)
function lookup(k: String) = if (values.containsKey(k)) values.getOrNull(k) else throw("missing")
warm = lookup("a")
result = lookup("b")
failure = new Dynamic {
  first = lookup("absent")
  second = throw("later")
}.toMap()
"#,
    )
    .unwrap();
    let program =
        compile_module_with_power_assertions(&crate::resolver::resolve_module(&parsed).unwrap())
            .unwrap();
    let mut vm = Vm::new(program.clone());
    vm.set_power_assertions(true);
    vm.set_profiling_enabled(profiling);
    vm.start(program.entry, vec![]).unwrap();
    let module = settle(&mut vm, &[]);
    let id = module.as_object().unwrap();
    vm.start_member(id, "warm").unwrap();
    assert_eq!(
        settle(&mut vm, std::slice::from_ref(&module)),
        Value::Int(1.into())
    );

    vm.start_member(id, "result").unwrap();
    for name in ["containsKey", "getOrNull"] {
        while !vm.frames.last().is_some_and(|frame| {
            matches!(vm.program.blocks[frame.block].get(frame.pc), Some(Instruction::GetMethod(method)) if method == name)
        }) {
            assert!(matches!(vm.poll(1), VmPoll::Yielded));
        }
        assert_eq!(vm.poll_fast_run(5), 0);
        vm.active_type_trackers = 1;
        assert_eq!(vm.poll_fast_run(6), 0);
        vm.active_type_trackers = 0;
        // A profiled call must reach `invoke_map_lookup` to be recorded.
        assert_eq!(vm.poll_fast_run(6), if profiling { 0 } else { 6 });
    }
    assert_eq!(
        settle(&mut vm, std::slice::from_ref(&module)),
        Value::Int(2.into())
    );

    vm.start_member(id, "failure").unwrap();
    let VmPoll::Ready(Err(error)) = vm.poll(10_000) else {
        panic!("expected first property to fail");
    };
    assert_eq!(error.message, "missing");
}

#[test]
fn cached_map_put_stays_within_the_poll_budget() {
    for (argument, cost) in [("k", 8), ("src[k]", 10)] {
        let source = format!(
            r#"function update(m, k, src) = m.put(k, {argument})
            warm = update(Map(), 1, Map(1, 1))[1]
            result = update(Map(), 2, Map(2, 2))[2]"#
        );
        let parsed = crate::parser::parse_module(&source).unwrap();
        let program = compile_module(&crate::resolver::resolve_module(&parsed).unwrap()).unwrap();
        for budget in cost - 2..=cost {
            let mut vm = Vm::new(program.clone());
            vm.start(program.entry, vec![]).unwrap();
            let module = settle(&mut vm, &[]);
            let id = module.as_object().unwrap();
            let roots = std::slice::from_ref(&module);
            vm.start_member(id, "warm").unwrap();
            assert_eq!(settle(&mut vm, roots), Value::Int(1.into()));
            vm.start_member(id, "result").unwrap();
            while !vm.frames.last().is_some_and(|frame| {
                matches!(vm.program.blocks[frame.block].get(frame.pc), Some(Instruction::GetMethod(method)) if method == "put")
            }) {
                assert!(matches!(vm.poll(1), VmPoll::Yielded));
            }
            let before = vm.instructions_executed();
            assert!(matches!(vm.poll(budget), VmPoll::Yielded));
            assert!(
                vm.instructions_executed() - before <= budget as u64,
                "{argument}: {budget}"
            );
            assert_eq!(settle(&mut vm, roots), Value::Int(2.into()));
        }
    }
}

#[test]
fn a_poll_never_runs_past_its_budget_across_property_runs_and_map_lookups() {
    let source = "values = Map(\"a\", 1)\n\
                  function lookup(k) = if (values.containsKey(k)) values.getOrNull(k) else 0\n\
                  function f(p) = (p) { a = 1; b = 2; c = 3; d = lookup(\"a\") }\n\
                  parent = new Dynamic { y = 0 }\n\
                  result = IntSeq(1, 40).fold(0, (acc, i) -> acc + f(parent).d)\n";
    let parsed = crate::parser::parse_module(source).unwrap();
    let program = compile_module(&crate::resolver::resolve_module(&parsed).unwrap()).unwrap();
    for budget in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 100_000] {
        let mut vm = Vm::new(program.clone());
        vm.start(program.entry, vec![]).unwrap();
        let module = settle(&mut vm, &[]);
        vm.start_member(module.as_object().unwrap(), "result")
            .unwrap();
        let value = loop {
            let before = vm.instructions_executed();
            let event = vm.poll(budget);
            assert!(vm.instructions_executed() - before <= budget as u64);
            match event {
                VmPoll::Yielded => {}
                VmPoll::Ready(value) => break value.unwrap(),
                event => panic!("unexpected event: {event:?}"),
            }
        };
        assert_eq!(value, Value::Int(40.into()));
        // The in-place run (two instructions here) needs a budget that covers it.
        assert_eq!(!vm.object_shapes.is_empty(), budget > 2, "budget {budget}");
    }
}
