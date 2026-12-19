use pkl_runtime::evaluation::{EvaluationOptions, scalar_expressions_with_options};

#[test]
fn denied_default_host_call_unwinds_before_next_persistent_call() {
    let results = scalar_expressions_with_options(
        "first = read(\"life:unsupported\")\nsecond = 42\n",
        "file:///m2-platform.pkl",
        "m2-platform",
        &["first".into(), "second".into(), "first".into()],
        EvaluationOptions::default(),
    )
    .expect("module setup succeeds");
    // Pinned Java same-evaluator first/first/second/first capture: Stage38 sequence oracle.
    let expected = "–– Pkl Error ––\nRefusing to read resource `life:unsupported` because it does not match any entry in the resource allowlist (`--allowed-resources`).\n\n1 | first = read(\"life:unsupported\")\n            ^^^^^^^^^^^^^^^^^^^^^^^^\nat m2-platform#first (file:///m2-platform.pkl)\n\n1 | first\n    ^^^^^\nat  (repl:text)\n";
    assert_eq!(results[0], Err(expected.into()));
    assert_eq!(results[1], Ok("42".into()));
    assert_eq!(results[2], results[0]);
}

#[test]
fn setup_failure_aborts_without_manufactured_call_results() {
    let result = scalar_expressions_with_options(
        "class {",
        "file:///m2-platform.pkl",
        "m2-platform",
        &["first".into(), "second".into()],
        EvaluationOptions::default(),
    );
    assert!(result.is_err());
}

#[test]
fn unresolved_class_argument_fails_before_every_query() {
    let results = scalar_expressions_with_options(
        "class C {}\ntypealias Broken = BrokenMissing\nbroken = Broken\nidentity = C.toString()\nerasedValue: Class<Broken> = C\nstable = 42\n",
        "file:///m2-platform.pkl",
        "m2-platform",
        &["stable".into(), "broken".into(), "stable".into()],
        EvaluationOptions::default(),
    )
    .unwrap();
    let error = "–– Pkl Error ––\nCannot find type `BrokenMissing`.\n\n2 | typealias Broken = BrokenMissing\n                       ^^^^^^^^^^^^^\nat m2-platform#Broken (file:///m2-platform.pkl)\n\nSearched in the following places:\n* Module `m2-platform` and any supermodules\n* Module `pkl#base`\n\n5 | erasedValue: Class<Broken> = C\n                       ^^^^^^\nat m2-platform (file:///m2-platform.pkl)\n";
    assert_eq!(results, vec![Err(error.into()); 3]);
}

#[test]
fn only_module_local_properties_enter_the_synthetic_query_module() {
    for (source, expected) in [
        (
            "local `true` = 11\nresult = `true`\n",
            Err("An unexpected error has occurred. Would you mind filing a bug report?".into()),
        ),
        (
            "result = new Dynamic { local `true` = 11; value = `true` }.value\n",
            Ok("11".into()),
        ),
        (
            "local function `true`(): Int = 11\nresult = `true`()\n",
            Ok("11".into()),
        ),
    ] {
        let results = scalar_expressions_with_options(
            source,
            "file:///m2-platform.pkl",
            "m2-platform",
            &["result".into(), "result".into()],
            EvaluationOptions::default(),
        )
        .unwrap();
        assert_eq!(results, vec![expected; 2]);
    }
}

#[test]
fn only_a_failing_collection_alias_adds_a_use_site_frame() {
    // Pkl 0.33.2 evaluateExpressionString. A successful key check must not
    // insert its alias frame into the following value mismatch.
    for (source, error) in [
        (
            "typealias A = Int(this<1)\nfunction f(v: Map<A,String>) = v\nresult = f(Map(0,1))\n",
            r#"–– Pkl Error ––
Expected value of type `String`, but got type `Int`.
Value: 1

2 | function f(v: Map<A,String>) = v
                        ^^^^^^
at m2-platform#f (file:///m2-platform.pkl)

3 | result = f(Map(0,1))
             ^^^^^^^^^^^
at m2-platform#result (file:///m2-platform.pkl)

1 | result
    ^^^^^^
at  (repl:text)
"#,
        ),
        (
            "typealias A = Int(this<1)\nfunction f(v: Set<A>) = v\nresult = f(Set(0,2))\n",
            r#"–– Pkl Error ––
Type constraint `this<1` violated.
Value: 2

1 | typealias A = Int(this<1)
                      ^^^^^^
at m2-platform#f (file:///m2-platform.pkl)

2 | function f(v: Set<A>) = v
                      ^
at m2-platform#f (file:///m2-platform.pkl)

3 | result = f(Set(0,2))
             ^^^^^^^^^^^
at m2-platform#result (file:///m2-platform.pkl)

1 | result
    ^^^^^^
at  (repl:text)
"#,
        ),
    ] {
        let results = scalar_expressions_with_options(
            source,
            "file:///m2-platform.pkl",
            "m2-platform",
            &["result".into()],
            EvaluationOptions::default(),
        )
        .unwrap();
        assert_eq!(results, vec![Err(error.into())]);
    }
}
