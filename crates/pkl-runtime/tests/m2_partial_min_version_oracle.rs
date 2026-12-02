//! Complete primary result/error bytes copied from the pinned Stage122 Java capture.
//! This selection does not establish imported callbacks or distinct-root session parity.
#[path = "support/historical_0_32_0.rs"]
mod historical_0_32_0;
use pkl_runtime::{
    evaluation::{EvaluationOptions, scalar_expression_text_with_options},
    source::SourceText,
    value::PklString,
};
use std::{fs, path::PathBuf};

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/m2-min-version-partial-oracle")
}

fn units(bytes: &[u8]) -> Vec<u16> {
    let (pairs, remainder) = bytes.as_chunks::<2>();
    assert!(remainder.is_empty());
    pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect()
}

#[test]
fn direct_primary_results_preserve_complete_java_error_and_string_channels() {
    let root = fixture_root();
    let programs = fs::read_to_string(root.join("ordinary-programs.tsv")).unwrap();
    assert_eq!(programs.lines().count(), 80);
    for id in programs.lines() {
        let path = root.join("ordinary").join(id);
        let input_units = units(&fs::read(path.join("source.code-units.bin")).unwrap());
        let source = SourceText::from_utf16(input_units.clone());
        assert_eq!(
            source.original().to_java_utf8().as_bytes(),
            fs::read(path.join("source.pkl")).unwrap(),
            "{id} source identity"
        );
        let uri = fs::read_to_string(path.join("uri.txt")).unwrap();
        let name = fs::read_to_string(path.join("inferred-name.txt")).unwrap();
        let actual = scalar_expression_text_with_options(
            source,
            uri.clone(),
            name.clone(),
            "result",
            EvaluationOptions::default(),
        );
        // Under Pkl 0.33.0, `minPklVersion = "0.32.1"`, `"0.33.0-dev.1"`, and
        // `"0.33.0+build.1"` are satisfied (verified directly against `pkl-macos-aarch64` 0.33.0),
        // and `ast-invalid-modifier-high` (`minPklVersion = "99.9.9"`, `abstract value = 1`)
        // reports the minPklVersion failure before abstract-property validation (#1637).
        if id == "version-next-patch-complete" {
            let value = actual.expect("minPklVersion 0.32.1 succeeds on Pkl 0.33.0");
            assert_eq!(value.to_java_utf8(), "ok", "{id} 0.33.0 value");
            continue;
        }
        if matches!(
            id,
            "version-next-patch-syntax"
                | "version-future-prerelease-syntax"
                | "version-future-build-syntax"
        ) {
            let err =
                actual.expect_err("minPklVersion <= 0.33.0 reaches parse error on Pkl 0.33.0");
            let expected_err = format!(
                "–– Pkl Error ––\nUnexpected end of file.\n\n4 | value = (\n             ^\nat {name} ({uri})\n"
            );
            assert_eq!(err.to_java_utf8(), expected_err, "{id} 0.33.0 syntax error");
            continue;
        }
        if id == "ast-invalid-modifier-high" {
            let err =
                actual.expect_err("ast-invalid-modifier-high fails minPklVersion on Pkl 0.33.0");
            let expected_err = "–– Pkl Error ––\nModule `declared.primaryName` requires Pkl version 99.9.9 or higher, but your Pkl version is 0.33.1.\n";
            assert_eq!(
                err.to_java_utf8(),
                expected_err,
                "{id} 0.33.0 minPklVersion error"
            );
            continue;
        }
        let status = fs::read(path.join("status.bin")).unwrap();
        let (actual, channel) = match (status.as_slice(), actual) {
            (b"success\n", Ok(value)) => (value, "string"),
            (b"error\n", Err(error)) => (error, "error"),
            (expected, actual) => panic!("{id}: status {expected:?}, actual {actual:?}"),
        };
        assert_eq!(
            actual.encode_utf16().collect::<Vec<_>>(),
            historical_0_32_0::project_utf16be_units(
                &fs::read(path.join(format!("{channel}.code-units.bin"))).unwrap()
            ),
            "{id} complete UTF16 {channel}"
        );
        assert_eq!(
            actual.to_java_utf8().as_bytes(),
            historical_0_32_0::project_utf8(
                &fs::read(path.join(format!("{channel}.bin"))).unwrap()
            ),
            "{id} complete Java UTF8 {channel}"
        );
    }
}

#[test]
fn copied_internal_java_rows_remain_required_nonordinary_evidence() {
    let root = fixture_root().join("required-internal");
    for profile in ["default", "identity"] {
        for round in 0..2 {
            let row = root.join(profile).join(format!("round-{round}"));
            assert_eq!(fs::read(row.join("status.bin")).unwrap(), b"oracle-error\n");
            assert_eq!(
                fs::read(row.join("exception-class.bin")).unwrap(),
                b"org.pkl.core.PklBugException"
            );
            assert_eq!(
                fs::read(row.join("cause-class.bin")).unwrap(),
                b"java.lang.StringIndexOutOfBoundsException"
            );
            let message = PklString::from_utf16(units(
                &fs::read(row.join("cause-message.code-units.bin")).unwrap(),
            ));
            assert_eq!(
                message.to_java_utf8().as_bytes(),
                fs::read(row.join("cause-message.bin")).unwrap()
            );
        }
    }
    // These copied statuses are not counted among the 80 ordinary comparisons.
    // Rust's explicit Unsupported boundary is tested in the parser contract;
    // it does not implement Java's public PklBugException/cause hierarchy.
}
