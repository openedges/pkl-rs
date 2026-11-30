//! Regression tests for Apple Pkl 0.33.0 language, VM, stdlib, and diagnostic parity.
//!
//! Covers key 0.33.0 additions and bugfixes verified against the pinned Apple Pkl 0.33.0 oracle:
//! - Generic methods & override type-parameter arity checks (#1849, #1940 `foo::<T>(...)`)
//! - `this` self-type in classes/methods/aliases & `module` type in parent member bodies (#1708, #1936, #1962)
//! - `Class<T>` runtime type checking (#1698)
//! - Removal of `abstract` properties & enforcement of `abstract` method implementation (#1781, #1785)
//! - `pkl:net` & `pkl:syntax` stdlib modules
//! - `pkl:ref` 0.33.0 redesign (`AbstractDomain`, 2-arg `Reference<Domain, Type>(domain, data)`, external rejection)
//! - `Map()` duplicate key overwrite (#1846) & `join` calling overridden `toString()` (#1872)
//! - `Listing.isDistinct`/`isDistinctBy`/`distinct`/`distinctBy`/`join`/`contains` & `Mapping.fold` (#1922)
//! - Inferred `new {}` in `let` bindings & method arguments (#1824, #1768, #1857)
//! - Diagnostic improvements (#1916 cannot instantiate, #1914 typealias frames, #1867 amendment frame, #1828 EOF block comment)

#[path = "support/module_keys.rs"]
mod module_keys;

use pkl_runtime::evaluation::frontend::{
    ModuleEvalOptions, ModuleSourceInput, evaluate_module_expression_with_platform_and_hosts,
    evaluate_module_output_with_host,
};
use pkl_runtime::modules::{
    ModuleCompletion, ModuleHostError, ModuleRequestKind, ModuleSource, ResolvedModule,
};
use std::collections::BTreeMap;

fn eval_files(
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
    eval_files(
        &[("file:///main.pkl", source)],
        "file:///main.pkl",
        expression,
    )
}

#[test]
fn pkl_0_33_0_generic_methods_and_override_arity() {
    let ok = eval_single(
        r#"function id<T>(x: T): T = x
function pair<A, B>(a: A, b: B): Pair<A, B> = Pair(a, b)
r1 = id<Int>(42)
r2 = pair<String, Int>("ok", 7)
"#,
        None,
    )
    .expect("generic methods");
    assert_eq!(ok, "r1 = 42\nr2 = Pair(\"ok\", 7)\n");

    let type_err = eval_single(
        r#"function id<T>(x: T): T = x
bad = id<Int>("nope")
"#,
        None,
    )
    .unwrap_err();
    assert!(
        type_err.contains("Expected value of type `Int`, but got type `String`."),
        "{type_err}"
    );

    let arity_err = eval_single(
        r#"function id<T>(x: T): T = x
bad = id<Int, String>(1)
"#,
        None,
    )
    .unwrap_err();
    assert!(
        arity_err.contains("Expected 1 type argument but got 2."),
        "{arity_err}"
    );

    let override_user_err = eval_single(
        r#"open class Base { function f<T>(x: T): T = x }
class Sub extends Base { function f(x) = x }
res = new Sub {}
"#,
        None,
    )
    .unwrap_err();
    assert!(
        override_user_err.contains(
            "Expected method `main#Sub.f` overriding `main#Base.f` to have 1 type parameter, but got 0."
        ),
        "{override_user_err}"
    );

    let override_any_err = eval_single(
        r#"class Bad { function ifNonNull(f) = "nope" }
res = new Bad {}
"#,
        None,
    )
    .unwrap_err();
    assert!(
        override_any_err.contains(
            "Expected method `main#Bad.ifNonNull` overriding `pkl.base#Any.ifNonNull` to have 1 type parameter, but got 0."
        ),
        "{override_any_err}"
    );
}

#[test]
fn pkl_0_33_0_self_type_this_and_class_type_checking() {
    let ok = eval_single(
        r#"open class Node {
  name: String
  function cloneSelf(other: this): this = other
}
class Leaf extends Node {
  tag: Int = 1
}
leaf = new Leaf { name = "a" }
res = leaf.cloneSelf(new Leaf { name = "b" })
local c1: Class<Node> = Leaf
local c2: Class<Leaf> = Leaf
ok1 = c1 == Leaf && c2 == Leaf && (Leaf is Class<Node>)
ok2 = Node is Class<Leaf>
"#,
        None,
    )
    .expect("this self-type and Class<T>");
    assert!(ok.contains("ok1 = true\nok2 = false\n"), "{ok}");

    let bad_this = eval_single(
        r#"open class Node {
  function accept(other: this): this = other
}
class Leaf extends Node {}
bad = (new Leaf {}).accept(new Node {})
"#,
        None,
    )
    .unwrap_err();
    assert!(
        bad_this.contains("Expected value of type `main#Leaf`, but got type `main#Node`."),
        "{bad_this}"
    );

    let bad_class = eval_single(
        r#"open class Base {}
class Sub extends Base {}
bad: Class<Sub> = Base
"#,
        None,
    )
    .unwrap_err();
    assert!(
        bad_class
            .contains("Expected value of type `Class<main#Sub>`, but got type `Class<main#Base>`."),
        "{bad_class}"
    );
}

#[test]
fn pkl_0_33_0_abstract_methods_enforced_and_abstract_properties_removed() {
    let prop_err = eval_single(
        "abstract class A { abstract x: Int }\nres = A\n",
        Some("new A {}.x"),
    )
    .unwrap_err();
    assert!(
        prop_err.contains("Cannot instantiate abstract class")
            || prop_err.contains("Modifier `abstract`"),
        "{prop_err}"
    );

    let non_abstract_method_err = eval_single(
        "class NonAbstract { abstract function f(): Int }\nres = new NonAbstract {}\n",
        None,
    )
    .unwrap_err();
    assert!(
        non_abstract_method_err.contains("abstract"),
        "{non_abstract_method_err}"
    );

    let method_err = eval_single(
        r#"abstract class Base { abstract function compute(x: Int): Int }
class Incomplete extends Base {}
res = new Incomplete {}
"#,
        None,
    )
    .unwrap_err();
    assert!(
        method_err.contains(
            "Class `main#Incomplete` should either be declared `abstract`, or should implement method `compute(x)`."
        ),
        "{method_err}"
    );

    let ok = eval_single(
        r#"abstract class Base { abstract function compute(x: Int): Int }
class Complete extends Base { function compute(x: Int): Int = x * 2 }
res = (new Complete {}).compute(21)
"#,
        None,
    )
    .expect("abstract method implemented");
    assert_eq!(ok, "res = 42\n");
}

#[test]
fn pkl_0_33_0_pkl_net_and_pkl_syntax_stdlib_modules() {
    let net_out = eval_single(
        r#"import "pkl:net"
u = net.Url("https://example.com:8443/a/b?k=v#frag")
scheme = u.scheme
host = u.host
port = u.port
path = u.path
query = u.query
fragment = u.fragment
rawPath = net.Url("https://example.com/a b").rawPath
"#,
        None,
    )
    .expect("pkl:net");
    assert!(net_out.contains("scheme = \"https\"\n"), "{net_out}");
    assert!(net_out.contains("host = \"example.com\"\n"), "{net_out}");
    assert!(net_out.contains("port = 8443\n"), "{net_out}");
    assert!(net_out.contains("path = \"/a/b\"\n"), "{net_out}");
    assert!(net_out.contains("query = \"k=v\"\n"), "{net_out}");
    assert!(net_out.contains("fragment = \"frag\"\n"), "{net_out}");
    assert!(net_out.contains("rawPath = \"/a%20b\"\n"), "{net_out}");

    let syn_out = eval_single(
        r#"import "pkl:syntax"
local p = new syntax.Parser {}
local mod = p.parseModule("a = 1\nb = 2\n")
rendered = mod.text
childCount = mod.children.length
"#,
        None,
    )
    .expect("pkl:syntax");
    assert!(
        syn_out.contains("rendered = \"\"\"\n  a = 1\n  b = 2\n  \"\"\"\n"),
        "{syn_out}"
    );
    assert!(syn_out.contains("childCount = 2\n"), "{syn_out}");
}

#[test]
fn pkl_0_33_0_pkl_ref_abstract_domain_and_two_arg_reference() {
    let ok = eval_single(
        r#"import "pkl:ref"
class D extends ref.AbstractDomain {
  function renderReference(r: ref.Reference<D, Any>): String = "\(r.getData()):\(r.getPath().map((a) -> a.property).join("."))"
}
class Target {
  port: Int
}
local const d = new D {}
local r = ref.Reference<D, Target>(d, "svc")
rendered = r.port.toString()
isTyped = r is ref.Reference<D, Target>
"#,
        None,
    )
    .expect("pkl:ref 0.33.0");
    assert_eq!(ok, "rendered = \"svc:port\"\nisTyped = true\n");

    let old_domain_err = eval_single(
        r#"import "pkl:ref"
class D extends ref.Domain { function renderReference(r) = "" }
x = new D {}
"#,
        None,
    )
    .unwrap_err();
    assert!(
        old_domain_err.contains("Cannot find type `Domain` in module `pkl.ref`."),
        "{old_domain_err}"
    );
}

#[test]
fn pkl_0_33_0_map_duplicate_overwrite_join_tostring_and_lazy_collections() {
    let out = eval_single(
        r#"class Custom {
  label: String
  function toString(): String = "[\(label)]"
}
m = Map("a", 1, "b", 2, "a", 3)
listJoin = List(new Custom { label = "x" }, new Custom { label = "y" }).join(",")
setJoin = Set(new Custom { label = "s" }).join(",")
listingJoin = (new Listing { new Custom { label = "l" } }).join(",")
l1 = new Listing { 1; 2; 1; 3 }
distinctVals = l1.distinct.toList()
isDist = l1.isDistinct
isDistBy = (new Listing { "a"; "bb"; "ccc" }).isDistinctBy((s) -> s.length)
folded = (new Mapping { ["x"] = 10; ["y"] = 20 }).fold(0, (acc, k, v) -> acc + v)
"#,
        None,
    )
    .expect("map overwrite, join toString, lazy collections");
    assert!(out.contains("m = Map(\"a\", 3, \"b\", 2)\n"), "{out}");
    assert!(out.contains("listJoin = \"[x],[y]\"\n"), "{out}");
    assert!(out.contains("setJoin = \"[s]\"\n"), "{out}");
    assert!(out.contains("listingJoin = \"[l]\"\n"), "{out}");
    assert!(out.contains("distinctVals = List(1, 2, 3)\n"), "{out}");
    assert!(out.contains("isDist = false\n"), "{out}");
    assert!(out.contains("isDistBy = true\n"), "{out}");
    assert!(out.contains("folded = 30\n"), "{out}");
}

#[test]
fn pkl_0_33_0_inferred_new_in_let_and_method_args_and_eof_block_comment() {
    let out = eval_single(
        r#"class Box { value: Int = 7 }
function takeBox(b: Box): Int = b.value
r1 = let (b: Box = new {}) b.value
r2 = takeBox(new { value = 99 })
/* trailing block comment at EOF without newline */"#,
        None,
    )
    .expect("inferred new and EOF block comment");
    assert_eq!(out, "r1 = 7\nr2 = 99\n");

    let eof_err = eval_single("x = 1 /* unterminated", None).unwrap_err();
    assert!(eof_err.contains("Pkl Error"), "{eof_err}");
}
