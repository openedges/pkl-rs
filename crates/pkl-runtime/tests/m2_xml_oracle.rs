//! Explicit-URI Java expression-string captures for XML renderer controls.
//! Compare Java UTF-8 replacement bytes and the original UTF-16 code units.
#[path = "support/historical_0_32_0.rs"]
mod historical_0_32_0;
use pkl_runtime::evaluation::{EvaluationOptions, scalar_expression_text_with_options};
use pkl_runtime::value::PklString;
use std::fs;
use std::path::{Path, PathBuf};

const CASES: [&str; 38] = [
    "scalar-value",
    "scalar-document",
    "document-options",
    "text-escape",
    "array-value",
    "object-value",
    "object-document",
    "indent-empty",
    "element-top-value",
    "element-top-document",
    "element-attributes",
    "element-nested",
    "element-inline-format",
    "inline-element",
    "inline-top",
    "comment-block",
    "comment-inline",
    "comment-invalid",
    "cdata-end",
    "null-top",
    "null-members",
    "null-elements",
    "key-nonstring",
    "invalid-root",
    "invalid-attribute",
    "invalid-element",
    "unsupported-duration",
    "type-converter",
    "path-converter",
    "converter-error",
    "annotation-property",
    "directive",
    "identity-lookalike",
    "supplementary",
    "lone-surrogate",
    "inline-property",
    "inline-entry",
    "inline-direct-element",
];

fn bytes(path: &Path, name: &str) -> Vec<u8> {
    fs::read(path.join(name))
        .unwrap_or_else(|error| panic!("{}: {error}", path.join(name).display()))
}

fn text(path: &Path, name: &str) -> String {
    String::from_utf8(bytes(path, name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn check_bytes(expected: &[u8], actual: &[u8], label: &str, mismatches: &mut Vec<String>) {
    if expected != actual {
        mismatches.push(format!("{label}: expected {expected:?}, actual {actual:?}"));
    }
}

fn check_text(
    folder: &Path,
    stem: &str,
    actual: &PklString,
    case: &str,
    mode: &str,
    mismatches: &mut Vec<String>,
) {
    let actual_units = actual
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect::<Vec<_>>();
    check_bytes(
        &historical_0_32_0::read_utf8_at(folder, stem),
        actual.to_java_utf8().as_bytes(),
        &format!("{case}/{mode}/{stem} UTF-8"),
        mismatches,
    );
    check_bytes(
        &historical_0_32_0::read_utf16be_bytes_at(folder, stem),
        &actual_units,
        &format!("{case}/{mode}/{stem} UTF-16"),
        mismatches,
    );
}

#[test]
fn java_xml_matches_full_expression_results() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/m2-xml-oracle");
    let roster = text(&root, "cases.txt");
    assert_eq!(roster.lines().collect::<Vec<_>>(), CASES);
    let mut mismatches = Vec::new();
    for case in CASES {
        let input = root.join(case);
        let source = text(&input, "module.pkl");
        let uri = text(&input, "uri.txt");
        let module = text(&input, "module-name.txt");
        let expression = text(&input, "expression.txt");
        assert_eq!(uri, format!("file:///stage141-xml/{case}/main.pkl"));
        assert_eq!(module, "main");
        assert_eq!(expression, "output.text");
        for (mode, power_assertions) in [("on", true), ("off", false)] {
            let orig = input.join(mode);
            let oracle =
                historical_0_32_0::oracle_0_33_0_path(&format!("m2-xml-oracle/{case}/{mode}"))
                    .unwrap_or_else(|| orig.clone());
            let actual = scalar_expression_text_with_options(
                source.as_str(),
                uri.as_str(),
                module.as_str(),
                expression.as_str(),
                EvaluationOptions { power_assertions },
            );
            let (status, stdout, stderr) = match actual {
                Ok(value) => (b"success\n".as_slice(), value, PklString::default()),
                Err(error) => (b"error\n".as_slice(), PklString::default(), error),
            };
            check_bytes(
                &bytes(&oracle, "result.status.bin"),
                status,
                &format!("{case}/{mode} status"),
                &mut mismatches,
            );
            check_text(
                &orig,
                "expression",
                &PklString::from(expression.as_str()),
                case,
                mode,
                &mut mismatches,
            );
            check_text(
                &oracle,
                "result.stdout",
                &stdout,
                case,
                mode,
                &mut mismatches,
            );
            check_text(
                &oracle,
                "result.stderr",
                &stderr,
                case,
                mode,
                &mut mismatches,
            );
            // Java exception classes are retained as provenance; Rust has no
            // corresponding Java class to compare. Require both captured files.
            let _ = bytes(&orig, "result.error-class.bin");
            let _ = bytes(&orig, "result.error-class.code-units.bin");
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
