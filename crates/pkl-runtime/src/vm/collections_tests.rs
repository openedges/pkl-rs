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
    let stable = value(&mut vm, "stable").as_object().unwrap();
    value(&mut vm, "second");
    assert!(
        vm.object_shapes
            .values()
            .any(|shape| shape.parent == stable)
    );
}

#[test]
fn instrumented_map_lookups_respect_poll_budget_and_trackers() {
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
        assert_eq!(vm.poll_fast_run(6), 6);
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
