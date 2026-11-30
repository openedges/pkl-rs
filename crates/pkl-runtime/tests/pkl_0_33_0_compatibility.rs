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

#[test]
fn pkl_0_33_0_speculative_type_args_bounded_and_iterative_type_drop_clone() {
    // Deep speculative rollback must not overflow the stack.
    let huge_spec = format!("x = f<Int{}>\n(1)\n", " ?".repeat(300_000));
    let err = eval_single(&huge_spec, None).unwrap_err();
    assert!(err.contains("Type nesting limit exceeded."), "{err}");

    // Valid generic call must not bypass the 32-level type nesting guard.
    let deep_call = format!(
        "function f<T>(a: Int) = a\nx = f<Int{}>(1)\n",
        " ?".repeat(100)
    );
    let err = eval_single(&deep_call, None).unwrap_err();
    assert!(err.contains("Type nesting limit exceeded."), "{err}");

    // Deep programmatic syntax::Type clone & drop must remain iterative on a small stack.
    let handle = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            use pkl_runtime::source::Span;
            use pkl_runtime::syntax::{Type, TypeKind};
            let mut ty = Type {
                parenthesized: false,
                unparenthesized_span: None,
                kind: TypeKind::Unknown,
                span: Span::new(0, 1),
            };
            for _ in 0..50_000 {
                ty = Type {
                    parenthesized: false,
                    unparenthesized_span: None,
                    kind: TypeKind::Nullable(Box::new(ty)),
                    span: Span::new(0, 1),
                };
            }
            let cloned = ty.clone();
            drop(cloned);
            drop(ty);
        })
        .expect("spawn small stack thread");
    handle
        .join()
        .expect("iterative Type clone/drop must not overflow stack");
}

#[test]
fn pkl_0_33_0_syntax_cyclic_node_yields_and_replacer_validates_node() {
    use pkl_runtime::evaluation::session::{SourceSession, SourceSessionOptions};
    use pkl_runtime::host::HostPoll;
    use pkl_runtime::modules::{ModuleSourceSpec, default_completion};
    use pkl_runtime::value::PklString;

    let cyclic_src = r#"import "pkl:syntax"
local n: syntax.Node = new syntax.Node {
  type = "module"
  parent = this
  children = List(this)
}
res = n.hasParentOfType("identifier")
"#;
    let mut session = SourceSession::module_evaluator(SourceSessionOptions::default());
    session
        .start_evaluation_output_bytes(
            ModuleSourceSpec {
                uri: PklString::from("file:///cyclic.pkl"),
                contents: Some(cyclic_src.into()),
            },
            0,
            Some(50),
        )
        .unwrap();
    let mut now = 0u64;
    let mut yielded = false;
    loop {
        match session.poll(now, 256) {
            HostPoll::Yielded => {
                yielded = true;
                now += 25;
            }
            HostPoll::Module { token, request } => {
                let comp = default_completion(&request).unwrap_or_else(|| match &request.kind {
                    ModuleRequestKind::SelectKey { .. }
                    | ModuleRequestKind::QueryCachePolicy { .. }
                    | ModuleRequestKind::QueryFragmentPaths { .. }
                    | ModuleRequestKind::ResolveImportUri { .. } => module_keys::complete(&request),
                    ModuleRequestKind::CheckImport { .. } => {
                        module_keys::defaults(&request).expect("default import policy")
                    }
                    ModuleRequestKind::ResolveKey {
                        key,
                        resolved_key_id,
                        ..
                    } => {
                        ModuleCompletion::KeyResolved(Ok(pkl_runtime::modules::ResolvedModuleKey {
                            id: *resolved_key_id,
                            key: key.clone(),
                            handle: key.handle.clone(),
                            module: ResolvedModule {
                                original_uri: key.uri.clone(),
                                resolved_uri: key.uri.clone(),
                                source_uri: key.uri.clone(),
                            },
                        }))
                    }
                    other => panic!("unexpected module request: {other:?}"),
                });
                session.complete_module(&token, comp, now).unwrap();
            }
            HostPoll::Read { token, .. } => {
                session.resume_default_read(&token, &[], &[], now).unwrap();
            }
            HostPoll::Ready(Err(err)) => {
                assert!(yielded, "step_syntax must yield before timeout");
                assert!(
                    err.message.to_java_utf8().contains("timed out")
                        || err.kind == pkl_runtime::value::ErrorKind::Timeout,
                    "unexpected error: {err:?}"
                );
                break;
            }
            HostPoll::Ready(Ok(val)) => panic!("expected timeout on cyclic node, got {val:?}"),
            other => panic!("unexpected poll during cyclic eval: {other:?}"),
        }
    }

    // Node.replaceChild* must reject non-Node replacer return values cleanly.
    let int_err = eval_single(
        r#"import "pkl:syntax"
local n = (new syntax.Parser {}).parseModule("x = 1")
res = n.replaceChildOfType("int_literal_expr", (_) -> 42)
"#,
        None,
    )
    .unwrap_err();
    assert!(
        int_err.contains("Expected value of type `pkl.syntax#Node`, but got type `Int`."),
        "{int_err}"
    );
    let dyn_err = eval_single(
        r#"import "pkl:syntax"
local n = (new syntax.Parser {}).parseModule("x = 1")
res = n.replaceChildOfType("int_literal_expr", (_) -> new Dynamic {
  type = "int_literal_expr"
  children = List()
  text = "9"
})
"#,
        None,
    )
    .unwrap_err();
    assert!(
        dyn_err.contains("Expected value of type `pkl.syntax#Node`, but got type `Dynamic`."),
        "{dyn_err}"
    );
}

#[test]
fn pkl_0_33_0_ref_abstract_domain_enforces_render_reference() {
    let err = eval_single(
        r#"import "pkl:ref"
class BadDomain extends ref.AbstractDomain {}
res = new BadDomain {}
"#,
        None,
    )
    .unwrap_err();
    assert!(
        err.contains(
            "Class `main#BadDomain` should either be declared `abstract`, or should implement method `renderReference(reference)`."
        ),
        "{err}"
    );

    let err_grandchild = eval_single(
        r#"import "pkl:ref"
abstract class MidDomain extends ref.AbstractDomain {}
class BadGrandchild extends MidDomain {}
res = new BadGrandchild {}
"#,
        None,
    )
    .unwrap_err();
    assert!(
        err_grandchild.contains(
            "Class `main#BadGrandchild` should either be declared `abstract`, or should implement method `renderReference(reference)`."
        ),
        "{err_grandchild}"
    );
}

#[test]
fn pkl_0_33_0_generic_builtin_methods_accept_and_check_type_arguments() {
    let ok = eval_single(
        r#"class Foo { a: Int }
lAdd = List(1, 2).add<Int>(3)
lFilt = List(1, "a").filterIsInstance<Int>(Int)
lFiltEmpty = List().filterIsInstance<String>(Int)
lGroup = List(1, 2).groupBy<Int>((x) -> x)
lZip = List(1).zip<String>(List("a"))
lToMap = List(1).toMap<Int, String>((x) -> x, (_) -> "a")
lFold = List(1, 2).fold<Int>(0, (a, b) -> a + b)
lFoldBack = List(1, 2).foldBack<Int>(0, (a, b) -> a + b)
lFoldIdx = List(1, 2).foldIndexed<Int>(0, (i, a, b) -> a + b)
lRed = List(1, 2).reduce<Int>((a, b) -> a + b)
lRedNull = List().reduceOrNull<String>((a, b) -> "x")
lRep = List(1, 2).replace<Int>(0, 9)
lRepNull = List(1, 2).replaceOrNull<Int>(0, 9)
lRepRange = List(1, 2).replaceRange<Int>(0, 1, List(9))
lRepRangeNull = List(1, 2).replaceRangeOrNull<Int>(0, 1, List(9))
sAdd = Set(1, 2).add<Int>(3)
sFilt = Set(1, "a").filterIsInstance<Int>(Int)
sGroup = Set(1, 2).groupBy<Int>((x) -> x)
sZip = Set(1).zip<String>(Set("a"))
sToMap = Set(1).toMap<Int, String>((x) -> x, (_) -> "a")
sFold = Set(1, 2).fold<Int>(0, (a, b) -> a + b)
sFoldBack = Set(1, 2).foldBack<Int>(0, (a, b) -> a + b)
sFoldIdx = Set(1, 2).foldIndexed<Int>(0, (i, a, b) -> a + b)
sRed = Set(1, 2).reduce<Int>((a, b) -> a + b)
sRedNull = Set(1, 2).reduceOrNull<Int>((a, b) -> a + b)
mPut = Map("a", 1).put<String, Int>("b", 2)
mToTyped = Map("a", 1).toTyped<Foo>(Foo).a
dToTyped = (new Dynamic { a = 1 }).toTyped<Foo>(Foo).a
isMap = IntSeq(1, 3).map<Int>((x) -> x)
isFold = IntSeq(1, 3).fold<Int>(0, (a, b) -> a + b)
lsFold = (new Listing { 1; 2 }).fold<Int>(0, (a, b) -> a + b)
lsFoldIdx = (new Listing { 1; 2 }).foldIndexed<Int>(0, (i, a, b) -> a + b)
mpFold = (new Mapping { ["a"] = 1 }).fold<Int>(0, (a, k, v) -> a + v)
"#,
        None,
    )
    .expect("all generic builtin methods accept explicit type arguments");
    assert!(ok.contains("lAdd = List(1, 2, 3)\n"), "{ok}");
    assert!(ok.contains("lFilt = List(1)\n"), "{ok}");
    assert!(ok.contains("lFiltEmpty = List()\n"), "{ok}");
    assert!(ok.contains("lRedNull = null\n"), "{ok}");
    assert!(ok.contains("mPut = Map(\"a\", 1, \"b\", 2)\n"), "{ok}");
    assert!(ok.contains("mToTyped = 1\n"), "{ok}");
    assert!(ok.contains("dToTyped = 1\n"), "{ok}");
    assert!(ok.contains("isMap = List(1, 2, 3)\n"), "{ok}");
    assert!(ok.contains("isFold = 6\n"), "{ok}");
    assert!(ok.contains("lsFold = 3\n"), "{ok}");
    assert!(ok.contains("lsFoldIdx = 3\n"), "{ok}");
    assert!(ok.contains("mpFold = 1\n"), "{ok}");

    for (case, expected) in [
        (
            "x = List(1).add<String>(2)",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = Set(1).add<String>(2)",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1).replace<String>(0, 2)",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1).replaceRange<String>(0, 1, List(2))",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1).filterIsInstance<String>(Int)",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1).groupBy<String>((x) -> x)",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1).zip<String>(List(2))",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1).toMap<String, Int>((x) -> x, (x) -> x)",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1).fold<String>(0, (a, b) -> \"ok\")",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1).foldBack<String>(0, (a, b) -> \"ok\")",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1).foldIndexed<String>(0, (i, a, b) -> \"ok\")",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = List(1, 2).reduce<String>((a, b) -> 1)",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = Map(\"a\", 1).put<String, Int>(2, 3)",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = Map(\"a\", 1).put<String, Int>(\"b\", \"c\")",
            "Expected value of type `Int`, but got type `String`.",
        ),
        (
            "class Foo { a: Int }\nclass Bar { a: Int }\nx = Map(\"a\", 1).toTyped<Bar>(Foo)",
            "Expected value of type `main#Bar`, but got type `main#Foo`.",
        ),
        (
            "class Foo { a: Int }\nclass Bar { a: Int }\nx = (new Dynamic { a = 1 }).toTyped<Bar>(Foo)",
            "Expected value of type `main#Bar`, but got type `main#Foo`.",
        ),
        (
            "x = IntSeq(1, 2).map<String>((i) -> i)",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = IntSeq(1, 2).fold<String>(0, (a, b) -> \"x\")",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = (new Listing { 1 }).fold<String>(0, (a, b) -> \"x\")",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = (new Mapping { [\"a\"] = 1 }).fold<String>(0, (a, k, v) -> \"x\")",
            "Expected value of type `String`, but got type `Int`.",
        ),
        (
            "x = Map(\"a\", 1).fold<String>(0, (a, k, v) -> \"x\")",
            "Expected value of type `String`, but got type `Int`.",
        ),
    ] {
        let err = eval_single(case, None).unwrap_err();
        assert!(err.contains(expected), "case `{case}` gave:\n{err}");
    }
}

#[test]
fn pkl_0_33_0_caught_exception_in_class_init_preserves_abstract_and_override_checks() {
    let abs_err = eval_single(
        r#"import "pkl:test"
abstract class Base { abstract function f(): Int }
class Bad extends Base {
  @Deprecated { message = test.catch(() -> throw("boom")) }
  function g(): Int = 1
}
res = new Bad {}
"#,
        None,
    )
    .unwrap_err();
    assert!(
        abs_err.contains("should either be declared `abstract`, or should implement method `f()`."),
        "{abs_err}"
    );

    let ovr_err = eval_single(
        r#"import "pkl:test"
open class Base { function f(): Int = 1 }
class Bad extends Base {
  @Deprecated { message = test.catch(() -> throw("boom")) }
  function f<T>(): Int = 2
}
res = new Bad {}
"#,
        None,
    )
    .unwrap_err();
    assert!(
        ovr_err.contains(
            "Expected method `main#Bad.f` overriding `main#Base.f` to have 0 type parameters, but got 1."
        ),
        "{ovr_err}"
    );
}

#[test]
fn pkl_0_33_0_typed_property_methods_override_arity_enforced() {
    for method in ["hasProperty", "getProperty", "getPropertyOrNull"] {
        let err = eval_single(
            &format!("class Bad {{\n  function {method}<T>(name: String): Any = false\n}}\nres = new Bad {{}}\n"),
            None,
        )
        .unwrap_err();
        assert!(
            err.contains(&format!(
                "Expected method `main#Bad.{method}` overriding `pkl.base#Typed.{method}` to have 0 type parameters, but got 1."
            )),
            "{method}: {err}"
        );
    }
}

#[test]
fn pkl_0_33_0_pure_member_string_concat_and_interp_respect_size_limit() {
    let concat_err = eval_single(
        r#"local mk = let (s = "a".repeat(10000000)) new Dynamic {
  big = s + s + s + s + s + s + s + s + s + s + s + s + s + s
}
res = (mk == new Dynamic { big = "x" })
"#,
        None,
    )
    .unwrap_err();
    assert!(
        concat_err.contains("String length exceeds maximum supported size."),
        "{concat_err}"
    );

    let interp_err = eval_single(
        r#"local mk = let (s = "a".repeat(10000000)) new Dynamic {
  big = "\(s)\(s)\(s)\(s)\(s)\(s)\(s)\(s)\(s)\(s)\(s)\(s)\(s)\(s)"
}
res = (mk == new Dynamic { big = "x" })
"#,
        None,
    )
    .unwrap_err();
    assert!(
        interp_err.contains("String length exceeds maximum supported size."),
        "{interp_err}"
    );
}

#[test]
fn pkl_0_33_0_profiler_non_ascii_uri_does_not_panic() {
    use pkl_runtime::evaluation::session::{SourceSession, SourceSessionOptions};
    use pkl_runtime::host::HostPoll;
    use pkl_runtime::modules::{ModuleSourceSpec, default_completion};
    use pkl_runtime::value::PklString;

    // Byte offset 5 falls inside the 3-byte UTF-8 sequence for '한' (bytes 3..6).
    let mut session = SourceSession::module_evaluator(SourceSessionOptions::default());
    session.set_profiling_enabled(true);
    session
        .start_evaluation_output_bytes(
            ModuleSourceSpec {
                uri: PklString::from("ab:한국.pkl"),
                contents: Some("x = 1 + 2\n".into()),
            },
            0,
            None,
        )
        .unwrap();
    let mut sampled = false;
    loop {
        match session.poll(0, 1) {
            HostPoll::Ready(res) => {
                let bytes = SourceSession::result_bytes(res.expect("non-ascii uri module"))
                    .expect("output bytes");
                assert_eq!(std::str::from_utf8(&bytes).unwrap(), "x = 3\n");
                assert!(sampled, "expected at least one stack sample");
                break;
            }
            HostPoll::Yielded => {
                let frames = session.sample_stack_frames();
                if !frames.is_empty() {
                    sampled = true;
                    assert!(frames.iter().all(|f| f.filename.is_none()));
                }
            }
            HostPoll::Module { token, request } => {
                let comp = default_completion(&request).unwrap_or_else(|| match &request.kind {
                    ModuleRequestKind::SelectKey { .. }
                    | ModuleRequestKind::QueryCachePolicy { .. }
                    | ModuleRequestKind::QueryFragmentPaths { .. }
                    | ModuleRequestKind::ResolveImportUri { .. } => module_keys::complete(&request),
                    ModuleRequestKind::ResolveKey {
                        key,
                        resolved_key_id,
                        ..
                    } => {
                        ModuleCompletion::KeyResolved(Ok(pkl_runtime::modules::ResolvedModuleKey {
                            id: *resolved_key_id,
                            key: key.clone(),
                            handle: key.handle.clone(),
                            module: ResolvedModule {
                                original_uri: key.uri.clone(),
                                resolved_uri: key.uri.clone(),
                                source_uri: key.uri.clone(),
                            },
                        }))
                    }
                    other => panic!("unexpected module request: {other:?}"),
                });
                session.complete_module(&token, comp, 0).unwrap();
            }
            HostPoll::Read { token, .. } => {
                session.resume_default_read(&token, &[], &[], 0).unwrap();
            }
            other => panic!("unexpected poll: {other:?}"),
        }
    }
}

#[test]
fn pkl_0_33_0_this_type_in_typealias_constraint_scoped_per_use_site() {
    let ok = eval_single(
        r#"typealias SelfCheck = Any(this is this)
a: SelfCheck = 1
b: SelfCheck = "hi"
"#,
        None,
    )
    .expect("distinct typealias use sites should not share closed this cache");
    assert_eq!(ok, "a = 1\nb = \"hi\"\n");

    let list_err = eval_single(
        r#"typealias SelfCheck = Any(this is this)
xs: List<SelfCheck> = List(1, "hi")
"#,
        None,
    )
    .unwrap_err();
    assert!(
        list_err.contains("Type constraint `this is this` violated."),
        "{list_err}"
    );

    let fn_err = eval_single(
        r#"typealias SelfCheck = Any(this is this)
function f(x: SelfCheck) = x
a = f(1)
b = f("hi")
"#,
        None,
    )
    .unwrap_err();
    assert!(
        fn_err.contains("Type constraint `this is this` violated."),
        "{fn_err}"
    );
}
