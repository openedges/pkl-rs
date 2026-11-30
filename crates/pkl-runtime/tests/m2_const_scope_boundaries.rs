//! Let and generator scopes contribute const barriers only inside their bodies.
use pkl_runtime::parser::parse_module;
use pkl_runtime::resolver::resolve_module;
use pkl_runtime::value::{RuntimeError, Value};
use pkl_runtime::vm::{Vm, VmPoll, compile_module};

fn finish(vm: &mut Vm) -> Result<Value, RuntimeError> {
    for _ in 0..1_000 {
        match vm.poll(100) {
            pkl_runtime::vm::VmPoll::Glob(_) => {
                panic!("unexpected glob request in non-glob regression")
            }
            VmPoll::Ready(result) => return result,
            VmPoll::Yielded => {}
            VmPoll::Log(_) | VmPoll::TransformFrame(_) => panic!("unexpected logger request"),
            VmPoll::Module(_) => panic!("unexpected module request"),
            VmPoll::Pending(_) => panic!("unexpected Host request"),
        }
    }
    panic!("const boundary evaluation did not finish")
}

fn result(body: &str) -> Result<Value, RuntimeError> {
    let source = format!("local threshold = 2\nvalue = 2\nfunction f() = 2\n{body}");
    let module = parse_module(&source).unwrap();
    let program = compile_module(&resolve_module(&module).unwrap()).unwrap();
    let mut vm = Vm::new(program.clone());
    vm.start(program.entry, vec![]).unwrap();
    let module = finish(&mut vm).unwrap().as_object().unwrap();
    vm.start_member(module, "result").unwrap();
    finish(&mut vm)
}

fn non_const(body: &str, name: &str) {
    assert_eq!(
        result(body).unwrap_err().message,
        format!("Cannot reference property `{name}` from here because it is not `const`."),
        "{body}"
    );
}

fn non_const_method(body: &str, name: &str) {
    assert_eq!(
        result(body).unwrap_err().message,
        format!("Cannot call method `{name}` from here because it is not `const`."),
        "{body}"
    );
}

#[test]
fn let_expressions_preserve_enclosing_const_requirements() {
    // Pkl 0.33.0 (#1911): let, for, spread, and when preserve enclosing const barriers.
    for body in [
        "let (n = 0) threshold",
        "let (_ = 0) threshold",
        "let (n = 0) let (m = 0) (() -> threshold).apply()",
        "let (n = threshold) n",
        "let (n: Int(this < threshold) = 1) n",
        "let (n = 0) (() -> threshold).apply()",
        "(() -> let (n = 0) threshold).apply()",
    ] {
        non_const(&format!("const result = {body}"), "threshold");
    }
    non_const_method("const result = let (n = 0) f()", "f");
    non_const("const result = let (n = 0) this.value", "value");
    non_const("const result = let (n = 0) module.value", "value");
}

#[test]
fn for_bodies_preserve_enclosing_const_requirements() {
    for body in [
        "for (n in List(0)) { threshold }",
        "for (n in List(0)) { let (m = 0) threshold }",
        "for (n in List(0)) { when (threshold > n) { threshold } }",
        "for (n in List(0)) { for (m in List(threshold)) { m } }",
        "threshold",
        "(() -> threshold).apply()",
        "for (n in List(0)) { (() -> threshold).apply() }",
    ] {
        non_const(
            &format!("const xs = new Listing {{ {body} }}\nresult = xs[0]"),
            "threshold",
        );
    }
    non_const_method(
        "const xs = new Listing { for (n in List(0)) { f() } }\nresult = xs[0]",
        "f",
    );
    non_const(
        "const xs = new Listing { for (n in List(0)) { module.value } }\nresult = xs[0]",
        "value",
    );
}

#[test]
fn eager_generator_inputs_enforce_enclosing_const_requirements() {
    for body in [
        "...List(threshold)",
        "for (n in List(threshold)) { n }",
        "when (threshold > 0) { 2 }",
        "...List((() -> threshold).apply())",
        "for (n in List((() -> threshold).apply())) { n }",
        "when ((() -> threshold > 0).apply()) { 2 }",
    ] {
        non_const(
            &format!("const xs = new Listing {{ {body} }}\nresult = xs[0]"),
            "threshold",
        );
    }
    non_const(
        "const xs = new Mapping { [threshold] = threshold }\nresult = xs[2]",
        "threshold",
    );
}

#[test]
fn finished_body_barriers_do_not_leak_into_siblings_or_module_lookups() {
    non_const(
        "const good = let (n = 0) threshold\nconst result = threshold",
        "threshold",
    );
    non_const(
        "const xs = new Listing { for (n in List(0)) { threshold }; threshold }\nresult = xs[1]",
        "threshold",
    );
    non_const(
        "class C { local threshold = 3; const x = let (n = 0) threshold }\nresult = new C {}.x",
        "threshold",
    );
    non_const(
        "class C { xs = new Listing { for (n in List(0)) { value } } }\nresult = new C {}.xs[0]",
        "value",
    );
}
