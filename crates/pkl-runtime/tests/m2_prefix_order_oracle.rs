//! Exact Java key/lambda diagnostics, one test per case and power mode.
#[path = "support/historical_0_32_0.rs"]
mod historical_0_32_0;
use pkl_runtime::evaluation::{EvaluationOptions, scalar_expression_with_options};
use std::{
    fs,
    path::{Path, PathBuf},
};
const CASES: [&str; 4] = [
    "duplicate-before-for",
    "generator-before-duplicate",
    "key-throw-before-for",
    "key-ok-generator-throw",
];
fn read(p: &Path) -> Vec<u8> {
    fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}
fn text(p: &Path) -> String {
    String::from_utf8(read(p)).unwrap()
}
fn verify(case: &str, mode: &str, power_assertions: bool) {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/m2-prefix-order");
    let folder = root.join(case);
    let source = text(&folder.join("module.pkl"));
    let uri = text(&folder.join("uri.txt"));
    let expression = text(&folder.join("expression.txt"));
    assert_eq!(uri, format!("file:///stage133-prefix-order/{case}.pkl"));
    assert_eq!(expression, "output.text");
    let oracle = folder.join(mode);
    let (status, stdout, stderr) = match scalar_expression_with_options(
        &source,
        &uri,
        case,
        &expression,
        EvaluationOptions { power_assertions },
    ) {
        Ok(v) => (b"success\n".as_slice(), v, String::new()),
        Err(e) => (b"error\n".as_slice(), String::new(), e),
    };
    assert_eq!(
        read(&oracle.join("result.status.bin")),
        status,
        "{case}/{mode} status"
    );
    for (stem, actual) in [
        ("expression", expression.as_str()),
        ("result.stdout", stdout.as_str()),
        ("result.stderr", stderr.as_str()),
    ] {
        assert_eq!(
            historical_0_32_0::project_utf8(&read(&oracle.join(format!("{stem}.bin")))),
            actual.as_bytes(),
            "{case}/{mode}/{stem} UTF-8"
        );
        assert_eq!(
            historical_0_32_0::project_utf16be_bytes(&read(
                &oracle.join(format!("{stem}.code-units.bin"))
            )),
            actual
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
            "{case}/{mode}/{stem} UTF-16"
        );
    }
    let _ = read(&oracle.join("result.error-class.bin"));
    let _ = read(&oracle.join("result.error-class.code-units.bin"));
}
#[test]
fn roster() {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/m2-prefix-order");
    assert_eq!(
        text(&root.join("cases.txt")).lines().collect::<Vec<_>>(),
        CASES
    );
}
macro_rules! observations { ($(($on:ident,$off:ident,$case:literal)),+ $(,)?) => { $( #[test] fn $on(){verify($case,"on",true)} #[test] fn $off(){verify($case,"off",false)} )+ }; }
observations!(
    (
        duplicate_before_on,
        duplicate_before_off,
        "duplicate-before-for"
    ),
    (
        generator_before_on,
        generator_before_off,
        "generator-before-duplicate"
    ),
    (key_throw_on, key_throw_off, "key-throw-before-for"),
    (
        generator_throw_on,
        generator_throw_off,
        "key-ok-generator-throw"
    ),
);
