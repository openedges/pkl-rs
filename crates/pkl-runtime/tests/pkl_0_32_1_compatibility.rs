//! Regression tests for Apple Pkl 0.32.1 compatibility fixes:
//! - #1788 (`ae781122`): Variable resolution of object body parameters in eager generators
//! - #1760 (`0237938b`): `eval -x` visibility of module-local members + `replTextPreamble`
//! - #1749 (`fedafc47`): Intermediate 3xx redirect response release before following/erroring

#[path = "support/module_keys.rs"]
mod module_keys;

use pkl_runtime::evaluation::frontend::{
    ModuleEvalOptions, ModuleSourceInput, evaluate_module_expression_with_platform_and_hosts,
    evaluate_module_output_with_host,
};
use pkl_runtime::host::http::{
    HttpClientConfig, HttpError, HttpRequest, HttpResponse, HttpTransport, RewritingHttpClient,
};
use pkl_runtime::modules::{
    ModuleCompletion, ModuleHostError, ModuleRequestKind, ModuleSource, ResolvedModule,
};
use pkl_runtime::repl::strip_expression_preamble;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

fn eval_module_with_files(
    files: &[(&str, &str)],
    primary_uri: &str,
    expression: Option<&str>,
) -> Result<String, String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (uri, text) in files {
        map.insert((*uri).to_string(), (*text).to_string());
    }
    let primary_text = map.get(primary_uri).expect("primary file").clone();
    let inferred_name = primary_uri
        .rsplit('/')
        .next()
        .unwrap_or("main")
        .strip_suffix(".pkl")
        .unwrap_or("main");
    let options = ModuleEvalOptions::default();
    let input = ModuleSourceInput {
        text: &primary_text,
        uri: primary_uri,
        inferred_name,
    };
    let mut module_host = |request: &pkl_runtime::modules::ModuleRequest| match &request.kind {
        ModuleRequestKind::SelectKey { .. }
        | ModuleRequestKind::QueryCachePolicy { .. }
        | ModuleRequestKind::QueryFragmentPaths { .. }
        | ModuleRequestKind::ResolveImportUri { .. } => module_keys::complete(request),
        ModuleRequestKind::CheckImport { .. } => {
            module_keys::defaults(request).expect("default import policy")
        }
        ModuleRequestKind::Resolve { original_uri, .. } => {
            ModuleCompletion::Resolved(Ok(ResolvedModule {
                original_uri: original_uri.clone(),
                resolved_uri: original_uri.clone(),
                source_uri: original_uri.clone(),
            }))
        }
        ModuleRequestKind::LoadSource { resolved, .. } => {
            let uri = resolved.original_uri.to_java_utf8();
            if let Some(text) = map.get(&uri) {
                let name = uri
                    .rsplit('/')
                    .next()
                    .unwrap_or("mod")
                    .strip_suffix(".pkl")
                    .unwrap_or("mod");
                ModuleCompletion::Source(Ok(ModuleSource {
                    text: text.as_str().into(),
                    inferred_name: name.into(),
                }))
            } else {
                ModuleCompletion::Source(Err(ModuleHostError::NotFound))
            }
        }
        other => panic!("unexpected module request: {other:?}"),
    };
    let result = match expression {
        Some(expr) => evaluate_module_expression_with_platform_and_hosts(
            input,
            expr,
            &options,
            None,
            &mut module_host,
            |_| None,
            |_| None,
        ),
        None => evaluate_module_output_with_host(input, &options, &mut module_host),
    };
    if result.exit_code == 0 {
        Ok(String::from_utf8(result.stdout).expect("utf8 stdout"))
    } else {
        Err(String::from_utf8(result.stderr).expect("utf8 stderr"))
    }
}

fn eval_single(source: &str, expression: Option<&str>) -> Result<String, String> {
    eval_module_with_files(
        &[("file:///main.pkl", source)],
        "file:///main.pkl",
        expression,
    )
}

// ---------------------------------------------------------------------------
// #1788 (ae781122): Object body parameters visible inside eager generators
// ---------------------------------------------------------------------------

#[test]
fn pkl_0_32_1_for_generator_resolves_object_body_param() {
    let src = r#"foo = new Mapping {
  default { key ->
    for (idx, char in key.split("")) {
      ["\(char)_\(idx)"] = "hi"
    }
  }
  ["zzz"] {}
}
"#;
    let out = eval_single(src, None).expect("forGeneratorObjectBodyParam");
    assert_eq!(
        out,
        "foo {\n  [\"zzz\"] {\n    [\"z_0\"] = \"hi\"\n    [\"z_1\"] = \"hi\"\n    [\"z_2\"] = \"hi\"\n  }\n}\n"
    );
}

#[test]
fn pkl_0_32_1_when_generator_resolves_object_body_param() {
    let src = r#"foo = new Mapping {
  default { key ->
    when (key is String) {
      bar = key
    }
  }
  ["x"] {}
}
"#;
    let out = eval_single(src, None).expect("whenGeneratorObjectBodyParam");
    assert_eq!(out, "foo {\n  [\"x\"] {\n    bar = \"x\"\n  }\n}\n");
}

#[test]
fn pkl_0_32_1_all_eager_generator_sites_resolve_object_body_params() {
    let src = r#"m1: Mapping<String, Dynamic> = new {
  default { key ->
    [key] = key.length
  }
  ["abc"] {}
}
r1 = m1["abc"]

m2: Mapping<String, Listing> = new {
  default { key ->
    ...key.split("")
  }
  ["xy"] {}
}
r2 = m2["xy"]

local baseMap = new Mapping {
  default = (key) -> new Listing { 1; 2 }
}
m3 = (baseMap) {
  default { key ->
    [[this == key]] = 100
  }
  [1] {}
}
r3 = m3[1]

m4: Mapping<String, Mapping<String, Dynamic>> = new {
  default { outerKey ->
    default { innerKey ->
      for (i in List(outerKey, innerKey)) {
        [i] = "\(outerKey):\(innerKey)"
      }
    }
    ["i"] {}
  }
  ["o"] {}
}
r4 = m4["o"]["i"]

m5: Mapping<String, Dynamic> = new {
  default { key ->
    when (let (key = "shadow") key == "shadow") {
      orig = key
    }
  }
  ["real"] {}
}
r5 = m5["real"]
"#;
    let out = eval_single(src, None).expect("eager generator sites with object body params");
    assert!(out.contains("r1 {\n  [\"abc\"] = 3\n}"), "{out}");
    assert!(out.contains("r2 {\n  \"x\"\n  \"y\"\n}"), "{out}");
    assert!(out.contains("r3 {\n  100\n  2\n}"), "{out}");
    assert!(
        out.contains("r4 {\n  [\"o\"] = \"o:i\"\n  [\"i\"] = \"o:i\"\n}"),
        "{out}"
    );
    assert!(out.contains("r5 {\n  orig = \"real\"\n}"), "{out}");
}

// ---------------------------------------------------------------------------
// #1760 (0237938b): `eval -x` visibility of local members + `replTextPreamble`
// ---------------------------------------------------------------------------

#[test]
fn pkl_0_32_1_eval_expression_reads_local_property_import_class_alias_and_const() {
    assert_eq!(eval_single("local foo = 1\n", Some("foo")).unwrap(), "1");
    assert_eq!(
        eval_single("local const c = 99\n", Some("c")).unwrap(),
        "99"
    );
    assert_eq!(
        eval_single("import \"pkl:base\"\n", Some("base")).unwrap(),
        "new ModuleClass {}"
    );
    assert_eq!(
        eval_single("local class C { x: Int = 7 }\n", Some("new C {}")).unwrap(),
        "new main#C { x = 7 }"
    );
    assert_eq!(
        eval_single(
            "local typealias MyInt = Int(this > 0)\n",
            Some("1 is MyInt")
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        eval_single("local x = 1\ny = 2\n", Some("let (x = 99) x + y")).unwrap(),
        "101"
    );
    assert_eq!(
        eval_single("local foo = 5\n", Some("new Dynamic { bar = foo }.bar")).unwrap(),
        "5"
    );
}

#[test]
fn pkl_0_32_1_eval_expression_throwing_local_property_stack_trace() {
    let err = eval_single("local foo = throw(\"uh oh\")\n", Some("foo")).unwrap_err();
    assert_eq!(
        err,
        concat!(
            "–– Pkl Error ––\n",
            "uh oh\n",
            "\n",
            "1 | local foo = throw(\"uh oh\")\n",
            "                ^^^^^^^^^^^^^^\n",
            "at main#foo (file:///main.pkl, line 1)\n",
            "\n",
            "1 | foo\n",
            "    ^^^\n",
            "at  (repl:text)\n",
        )
    );
}

#[test]
fn pkl_0_32_1_eval_expression_does_not_expose_local_methods_or_parent_locals() {
    // Matches Apple Pkl 0.32.1 `VmUtils.buildSyntheticModuleText`: local methods are
    // not in `module.getMembers()` and remain invisible to `-x`.
    let fn_err = eval_single("local function f(x) = x + 1\n", Some("f(2)")).unwrap_err();
    assert!(fn_err.contains("Cannot find method `f`."), "{fn_err}");

    // Amended modules expose only their own locals, never parent locals.
    let files = [
        ("file:///parent.pkl", "local pLocal = 1\npPub = 2\n"),
        (
            "file:///child.pkl",
            "amends \"parent.pkl\"\nlocal cLocal = 3\n",
        ),
    ];
    assert_eq!(
        eval_module_with_files(&files, "file:///child.pkl", Some("cLocal")).unwrap(),
        "3"
    );
    assert_eq!(
        eval_module_with_files(&files, "file:///child.pkl", Some("pPub")).unwrap(),
        "2"
    );
    let parent_local_err =
        eval_module_with_files(&files, "file:///child.pkl", Some("pLocal")).unwrap_err();
    assert!(
        parent_local_err.contains("Cannot find property `pLocal`."),
        "{parent_local_err}"
    );
}

#[test]
fn eval_expression_uses_effective_local_flags_after_repeated_modifiers() {
    let parent = ("file:///plain.pkl", "open module plain\nresult = 1\n");
    let query = |child: &str| {
        eval_module_with_files(
            &[parent, ("file:///child.pkl", child)],
            "file:///child.pkl",
            Some("result"),
        )
    };
    for header in ["", "amends \"plain.pkl\"\n", "extends \"plain.pkl\"\n"] {
        assert_eq!(
            query(&format!("{header}local local result = 2\n")).unwrap(),
            "2"
        );
    }
    assert_eq!(
        query("amends \"plain.pkl\"\nlocal local newMember = 1\n").unwrap_err(),
        "–– Pkl Error ––\nCannot find property `newMember` in module `plain`.\n\n2 | local local newMember = 1\n                ^^^^^^^^^\nat child (file:///child.pkl, line 2)\n\nAvailable properties in module `plain`:\noutput\nresult\n"
    );
}

#[test]
fn derived_modifier_without_a_source_token_reports_the_pinned_builder_error() {
    for modifiers in [
        "local local local",
        "abstract abstract abstract",
        "hidden hidden local",
    ] {
        let source = format!("{modifiers} result = 1\n");
        assert_eq!(
            eval_single(&source, Some("result")).unwrap_err(),
            "An unexpected error has occurred. Would you mind filing a bug report?"
        );
    }
}

#[test]
fn keyword_identifier_classes_evaluate_through_output_but_fail_in_synthetic_locals() {
    for source in [
        include_str!("../../../tests/fixtures/m2/token-stage97-true-identifier-classes.pkl"),
        include_str!("../../../tests/fixtures/m2/token-stage97-false-identifier-classes.pkl"),
        include_str!("../../../tests/fixtures/m2/token-stage97-null-identifier-classes.pkl"),
    ] {
        assert_eq!(
            eval_single(source, Some("result")).unwrap_err(),
            "An unexpected error has occurred. Would you mind filing a bug report?"
        );
        assert_eq!(
            eval_single(source, Some("output.text")).unwrap(),
            "result = \"List(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11)\"\n"
        );
    }
}

#[test]
fn pkl_0_32_1_eval_expression_fails_on_a_local_name_the_synthetic_module_cannot_parse() {
    // `VmUtils.buildSyntheticModuleText` writes ``local `true` `` unquoted, so every parsed
    // `-x` expression except `output.text` hits the upstream bug report; a parse error wins.
    let src = "local `true` = 1\nresult = `true`\n";
    let bug = "An unexpected error has occurred. Would you mind filing a bug report?";
    for expression in ["result", "missing", "module"] {
        assert_eq!(eval_single(src, Some(expression)).unwrap_err(), bug);
    }
    assert_eq!(
        eval_single(src, Some("output.text")).unwrap(),
        "result = 1\n"
    );
    let parse_err = eval_single(src, Some("result +")).unwrap_err();
    assert!(parse_err.contains("Unexpected end of file."), "{parse_err}");
    assert_eq!(
        eval_single("local `𐐀` = 1\nresult = 2\n", Some("result")).unwrap_err(),
        bug
    );
    // Only amending modules put local methods on the module object.
    for (mode, expected) in [("amends", Err(bug)), ("extends", Ok("2"))] {
        let child = format!("{mode} \"plain.pkl\"\nlocal function `true`() = 1\nresult = 2\n");
        assert_eq!(
            eval_module_with_files(
                &[
                    ("file:///plain.pkl", "open module plain\nresult = 1\n"),
                    ("file:///child.pkl", &child)
                ],
                "file:///child.pkl",
                Some("result"),
            ),
            expected.map(str::to_owned).map_err(str::to_owned)
        );
    }
    assert_eq!(
        eval_single("local function `true`() = 1\nresult = 2\n", Some("result")).unwrap(),
        "2"
    );
    // Two `local` modifiers clear the local bit (VmModifier), so the runtime member decides.
    assert_eq!(
        eval_single("local local `true` = 1\nresult = 2\n", Some("result")).unwrap(),
        "2"
    );
    assert_eq!(
        eval_single("local `é` = 1\nresult = 2\n", Some("result")).unwrap(),
        "2"
    );
}

#[test]
fn pkl_0_32_1_repl_text_preamble_not_trimmed_in_normal_module_eval() {
    let src = "// make sure that we don't trim this identifier when not using the expression evaluator\n\
// see VmUtils.buildSyntheticModuleText()\n\
`THE REPL TEXT EXPR` = throw(\"uh oh\")\n";
    let err = eval_single(src, None).unwrap_err();
    assert!(
        err.contains(
            "3 | `THE REPL TEXT EXPR` = throw(\"uh oh\")\n                           ^^^^^^^^^^^^^^"
        ),
        "expected untrimmed `THE REPL TEXT EXPR` property line, got:\n{err}"
    );
}

#[test]
fn pkl_0_32_1_repl_strip_expression_preamble_only_strips_leading_synthetic_prefix() {
    let synthetic = "–– Pkl Error ––\nuh oh\n\n1 | `THE REPL TEXT EXPR` = throw(\"uh oh\")\n                           ^^^^^^^^^^^^^^\nat  (repl:pkl0)\n";
    let stripped = strip_expression_preamble(synthetic);
    assert_eq!(
        stripped,
        "–– Pkl Error ––\nuh oh\n\n1 | throw(\"uh oh\")\n    ^^^^^^^^^^^^^^\nat  (repl:pkl0)\n"
    );

    // Literal occurrence inside an expression string must NOT be stripped.
    let literal = "–– Pkl Error ––\nuh oh\n\n1 | throw(\"`THE REPL TEXT EXPR` = \")\n    ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^\nat  (repl:pkl0)\n";
    assert_eq!(strip_expression_preamble(literal), literal);
}

// ---------------------------------------------------------------------------
// #1749 (fedafc47): Close intermediate redirect response bodies before following
// ---------------------------------------------------------------------------

struct TrackingRedirectTransport {
    responses: Mutex<std::collections::VecDeque<HttpResponse>>,
    events: Arc<Mutex<Vec<String>>>,
}

impl HttpTransport for TrackingRedirectTransport {
    fn send_single_hop(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        self.events
            .lock()
            .unwrap()
            .push(format!("send:{}", request.uri));
        let mut queue = self.responses.lock().unwrap();
        Ok(queue.pop_front().expect("queued response"))
    }

    fn release_redirect_response(&self, request: &HttpRequest, response: HttpResponse) {
        self.events
            .lock()
            .unwrap()
            .push(format!("release:{}:{}", request.uri, response.status));
        drop(response);
    }
}

#[test]
fn pkl_0_32_1_releases_intermediate_redirect_response_before_following_and_on_all_errors() {
    // 1. Successful redirect chain: release happens strictly BEFORE next hop send.
    let events = Arc::new(Mutex::new(Vec::new()));
    let transport = TrackingRedirectTransport {
        responses: Mutex::new(std::collections::VecDeque::from([
            HttpResponse {
                status: 302,
                headers: vec![("Location".into(), "/bar.pkl".into())],
                body: b"redirecting...".to_vec(),
            },
            HttpResponse {
                status: 200,
                headers: vec![],
                body: b"ok = 1\n".to_vec(),
            },
        ])),
        events: Arc::clone(&events),
    };
    let client = RewritingHttpClient::new(HttpClientConfig::default(), transport);
    let resp = client
        .get("https://example.com/foo.pkl", |_| Ok(()))
        .expect("redirect succeeds");
    assert_eq!(resp.status, 200);
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            "send:https://example.com/foo.pkl",
            "release:https://example.com/foo.pkl:302",
            "send:https://example.com/bar.pkl",
        ]
    );

    // 2. All 4 redirect error paths must STILL release the intermediate 3xx response.
    let error_cases: [(&str, HttpResponse, usize); 4] = [
        (
            "too-many-redirects",
            HttpResponse {
                status: 302,
                headers: vec![("Location".into(), "/next".into())],
                body: b"hop".to_vec(),
            },
            0,
        ),
        (
            "missing-location",
            HttpResponse {
                status: 302,
                headers: vec![],
                body: b"no location".to_vec(),
            },
            5,
        ),
        (
            "malformed-uri",
            HttpResponse {
                status: 302,
                headers: vec![("Location".into(), "http://[::1".into())],
                body: b"bad uri".to_vec(),
            },
            5,
        ),
        (
            "https-to-http-downgrade",
            HttpResponse {
                status: 301,
                headers: vec![("Location".into(), "http://example.com/downgrade".into())],
                body: b"downgrade".to_vec(),
            },
            5,
        ),
    ];

    for (label, redirect_resp, max_redirects) in error_cases {
        let events = Arc::new(Mutex::new(Vec::new()));
        let expected_status = redirect_resp.status;
        let transport = TrackingRedirectTransport {
            responses: Mutex::new(std::collections::VecDeque::from([redirect_resp])),
            events: Arc::clone(&events),
        };
        let cfg = HttpClientConfig {
            max_redirects,
            ..Default::default()
        };
        let client = RewritingHttpClient::new(cfg, transport);
        let err = client
            .get("https://example.com/start.pkl", |_| Ok(()))
            .expect_err(label);
        assert!(
            matches!(err, HttpError::HttpClientException(_)),
            "{label}: unexpected error {err:?}"
        );
        assert_eq!(
            *events.lock().unwrap(),
            vec![
                "send:https://example.com/start.pkl".to_string(),
                format!("release:https://example.com/start.pkl:{expected_status}"),
            ],
            "{label}: intermediate 3xx response was not released"
        );
    }
}
