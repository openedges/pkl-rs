//! Stage89 sibling-order CLI oracle controls. Every expected byte comes from two pinned Java invocations.
#[path = "support/historical_0_32_0.rs"]
mod historical_0_32_0;
#[path = "support/module_keys.rs"]
mod module_keys;
use pkl_runtime::evaluation::frontend::{
    DiagnosticProfile, ModuleEvalOptions, ModuleSourceInput, evaluate_module_output_with_host,
};
use pkl_runtime::modules::{ModuleCompletion, ModuleRequestKind, ModuleSource, ResolvedModule};

struct Expected<'a> {
    uri: &'a str,
    stdout: &'a [u8],
    stderr: &'a [u8],
    exit: &'a str,
}

fn check(id: &str, source: &str, base: Option<&str>, repeats: &[Expected<'_>; 2]) {
    let options = ModuleEvalOptions {
        no_cache: true,
        no_project: true,
        settings: "pkl:settings".into(),
        properties: Vec::new(),
        environment: Vec::new(),
        diagnostic_profile: DiagnosticProfile::CliBundledSettings,
    };
    for (attempt, expected) in repeats.iter().enumerate() {
        let result = evaluate_module_output_with_host(
            ModuleSourceInput {
                text: source,
                uri: expected.uri,
                inferred_name: "main",
            },
            &options,
            |request| {
                if let Some(completion) = module_keys::defaults(request) {
                    return completion;
                }
                match &request.kind {
                    ModuleRequestKind::Resolve { original_uri, .. } => {
                        ModuleCompletion::Resolved(Ok(ResolvedModule {
                            original_uri: original_uri.clone(),
                            resolved_uri: original_uri.clone(),
                            source_uri: original_uri.clone(),
                        }))
                    }
                    ModuleRequestKind::LoadSource { resolved, .. } => {
                        assert_eq!(
                            resolved
                                .original_uri
                                .as_str()
                                .expect("fixture URI must contain Unicode scalar values")
                                .rsplit('/')
                                .next(),
                            Some("base.pkl")
                        );
                        ModuleCompletion::Source(Ok(ModuleSource {
                            text: base.expect("authored base module").into(),
                            inferred_name: "base".into(),
                        }))
                    }
                    _ => panic!("unexpected module request: {:?}", request.kind),
                }
            },
        );
        let (expected_exit, expected_stdout, expected_stderr) =
            historical_0_32_0::oracle_0_33_0_cli(&format!(
                "m2-super-scope-sibling/{id}/repeat-{attempt}"
            ))
            .unwrap_or_else(|| {
                (
                    expected.exit.parse::<i32>().unwrap(),
                    expected.stdout.to_vec(),
                    historical_0_32_0::project_utf8(expected.stderr),
                )
            });
        assert_eq!(
            result.exit_code, expected_exit,
            "{id} repeat {attempt} exit"
        );
        assert_eq!(
            result.stdout, expected_stdout,
            "{id} repeat {attempt} complete stdout"
        );
        assert_eq!(
            result.stderr, expected_stderr,
            "{id} repeat {attempt} complete stderr"
        );
    }
}

macro_rules! cli_case {
    ($test:ident, $id:literal, $base:expr) => {
        #[test]
        fn $test() {
            check(
                $id,
                include_str!(concat!(
                    "../../../tests/fixtures/m2-super-scope-sibling/",
                    $id,
                    "/main.pkl"
                )),
                $base,
                &[
                    Expected {
                        uri: include_str!(concat!(
                            "../../../tests/fixtures/m2-super-scope-sibling/",
                            $id,
                            "/repeat-0/uri.txt"
                        )),
                        stdout: include_bytes!(concat!(
                            "../../../tests/fixtures/m2-super-scope-sibling/",
                            $id,
                            "/repeat-0/stdout.bin"
                        )),
                        stderr: include_bytes!(concat!(
                            "../../../tests/fixtures/m2-super-scope-sibling/",
                            $id,
                            "/repeat-0/stderr.bin"
                        )),
                        exit: include_str!(concat!(
                            "../../../tests/fixtures/m2-super-scope-sibling/",
                            $id,
                            "/repeat-0/exit.txt"
                        )),
                    },
                    Expected {
                        uri: include_str!(concat!(
                            "../../../tests/fixtures/m2-super-scope-sibling/",
                            $id,
                            "/repeat-1/uri.txt"
                        )),
                        stdout: include_bytes!(concat!(
                            "../../../tests/fixtures/m2-super-scope-sibling/",
                            $id,
                            "/repeat-1/stdout.bin"
                        )),
                        stderr: include_bytes!(concat!(
                            "../../../tests/fixtures/m2-super-scope-sibling/",
                            $id,
                            "/repeat-1/stderr.bin"
                        )),
                        exit: include_str!(concat!(
                            "../../../tests/fixtures/m2-super-scope-sibling/",
                            $id,
                            "/repeat-1/exit.txt"
                        )),
                    },
                ],
            );
        }
    };
}

cli_case!(
    class_object_then_super_implicit_parent_error,
    "class-object-then-super",
    None
);
cli_case!(
    class_mixed_listing_then_super,
    "class-mixed-listing-then-super",
    None
);
cli_case!(
    extends_module_object_implicit_parent_error,
    "extends-module-object-then-super",
    Some(include_str!(
        "../../../tests/fixtures/m2-super-scope-sibling/extends-module-object-then-super/base.pkl"
    ))
);
cli_case!(
    class_object_then_super_explicit_dynamic,
    "class-object-then-super-explicit-dynamic",
    None
);
cli_case!(
    extends_module_object_then_super_explicit_dynamic,
    "extends-module-object-then-super-explicit-dynamic",
    Some(include_str!(
        "../../../tests/fixtures/m2-super-scope-sibling/extends-module-object-then-super-explicit-dynamic/base.pkl"
    ))
);
