//! Token keyword queries from pinned Pkl 0.32.0 Java (with 0.33.0 and 0.33.2 deltas).
//! Compare full status, UTF8/UTF16 results and ordered Logger fields; Java
//! exception/class/cause metadata is retained in fixtures, not compared here.
#[path = "support/historical_0_32_0.rs"]
mod historical_0_32_0;
#[path = "support/module_keys.rs"]
mod module_keys;
use pkl_runtime::{probe::SourceProbe, value::PklString};
use std::{
    fs,
    path::{Path, PathBuf},
};
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/m2-token-stage97-oracle")
}
fn field(path: &Path, name: &str, actual: &[u16]) -> bool {
    historical_0_32_0::matches_field_at(path, name, actual)
}
fn capture(path: Option<&Path>, name: &str, value: &[u16]) {
    if let Some(path) = path {
        fs::write(
            path.join(format!("{name}.bin")),
            PklString::from_utf16(value.to_vec())
                .to_java_utf8()
                .as_bytes(),
        )
        .unwrap();
        fs::write(
            path.join(format!("{name}.code-units.bin")),
            value
                .iter()
                .flat_map(|x| x.to_be_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }
}
fn run(program: &str, count: usize, power_assertions: bool) {
    let input = root().join(program);
    let source = fs::read_to_string(input.join("module.pkl")).unwrap();
    let uri = fs::read_to_string(input.join("uri.txt")).unwrap();
    let queries = fs::read_to_string(input.join("queries.tsv")).unwrap();
    assert_eq!(
        queries.lines().count(),
        count,
        "exact admitted query inventory"
    );
    let capture_root = std::env::var_os("PKL_FRAME_CAPTURE_DIR").map(PathBuf::from);
    let mut failures = Vec::new();
    for repeat in 0..2 {
        let mut probe =
            SourceProbe::new_module_evaluator("compact", true, false, power_assertions).unwrap();
        for (index, line) in queries.lines().enumerate() {
            let columns = line.split('\t').collect::<Vec<_>>();
            let (id, expression) = match columns.as_slice() {
                ["string", id, expression] | [id, expression] => (*id, *expression),
                _ => panic!("expected original two-column or string-mode query"),
            };
            let row_dir = format!("{index:03}-{id}");
            let expected = historical_0_32_0::oracle_0_33_0_row(
                "m2-token-stage97-oracle",
                program,
                repeat,
                &row_dir,
            )
            .unwrap_or_else(|| input.join(format!("repeat-{repeat}")).join(&row_dir));
            assert_eq!(
                fs::read(expected.join("expression.bin")).unwrap(),
                expression.as_bytes()
            );
            let actual_dir = capture_root.as_ref().map(|r| {
                r.join(program)
                    .join(format!("repeat-{repeat}"))
                    .join(format!("{index:03}-{id}"))
            });
            if let Some(p) = &actual_dir {
                fs::create_dir_all(p).unwrap();
            }
            probe
                .evaluate_module_source(&uri, Some(&source), expression, 0, None)
                .unwrap();
            let mut terminal = None;
            let mut logs = 0usize;
            let mut row_logs_match = true;
            for _ in 0..200_000 {
                probe.collect();
                let event = probe.poll(0, 1).unwrap();
                probe.collect();
                if event.kind == "yield" {
                    continue;
                }
                if event.kind == "module-request" {
                    let token = event.token.as_deref().unwrap();
                    assert!(module_keys::complete_probe(&mut probe, token, 0).unwrap());
                    continue;
                }
                if event.kind == "log" {
                    let log = event.log.as_ref().unwrap();
                    let position = format!(
                        "{}:{}-{}:{}",
                        log.start_line, log.start_column, log.end_line, log.end_column
                    );
                    let fields = [
                        log.level.encode_utf16().collect::<Vec<_>>(),
                        log.message.clone(),
                        log.module_uri.clone(),
                        log.member_name
                            .clone()
                            .unwrap_or_else(|| "null".encode_utf16().collect()),
                        position.encode_utf16().collect(),
                    ];
                    for (name, actual) in ["level", "message", "module-uri", "member", "position"]
                        .iter()
                        .zip(&fields)
                    {
                        let name = format!("log-{logs:03}.{name}");
                        capture(actual_dir.as_deref(), &name, actual);
                        if !expected.join(format!("{name}.bin")).exists()
                            || !field(&expected, &name, actual)
                        {
                            row_logs_match = false;
                            failures.push(format!("{program}/{id}: Logger {name}"));
                        }
                    }
                    logs += 1;
                    probe
                        .acknowledge_log(event.token.as_deref().unwrap(), None, 0)
                        .unwrap();
                    continue;
                }
                assert!(
                    matches!(event.kind, "value" | "error"),
                    "unexpected pending event: {event:?}"
                );
                terminal = Some(event);
                break;
            }
            let event = terminal.expect("bounded token query");
            let actual_status = match event.kind {
                "value" => "success\n",
                "error" if event.disposition == Some("language-error") => "error\n",
                "error" if event.disposition == Some("oracle-error") => "oracle-error\n",
                _ => "unsupported-or-api-error\n",
            };
            let stdout = event.value.as_deref().unwrap_or(&[]);
            let stderr = event.error.as_deref().unwrap_or(&[]);
            capture(actual_dir.as_deref(), "result.stdout", stdout);
            capture(actual_dir.as_deref(), "result.stderr", stderr);
            if let Some(p) = &actual_dir {
                fs::write(p.join("result.status.bin"), actual_status).unwrap();
                fs::write(p.join("logs.count.bin"), format!("{logs}\n")).unwrap();
            }
            let expected_logs = fs::read(expected.join("logs.count.bin")).unwrap();
            let equal = fs::read(expected.join("result.status.bin")).unwrap()
                == actual_status.as_bytes()
                && field(&expected, "result.stdout", stdout)
                && field(&expected, "result.stderr", stderr)
                && expected_logs == format!("{logs}\n").as_bytes()
                && row_logs_match;
            eprintln!("token-row program={program} repeat={repeat} id={id} exact_match={equal}");
            if !equal {
                failures.push(format!(
                    "{program}/{id}/repeat-{repeat}: {event:?}; logs={logs}, expected-count-bytes={expected_logs:?}"
                ));
            }
        }
        probe.close();
        assert_eq!(probe.collect().slots, 0);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn java_true_keyword_branches() {
    run("token-stage97-true-identifier-classes", 1, false);
    run("token-stage97-true-delimiter-classes", 1, false);
    run("token-stage97-true-literal-at-EOF", 1, false);
    run("token-stage97-true-comment-newline-success", 1, false);
    run(
        "token-stage97-true-supplementary-identifier-boundary",
        1,
        false,
    );
    run("token-stage97-true-reserved-bare-declaration", 1, false);
}

#[test]
fn java_true_historical_controls() {
    run("true-identifier-boundaries", 1, false);
    run("true-comment-eof", 1, false);
    run("true-bare-declaration", 1, false);
}

#[test]
fn java_false_keyword_branches() {
    run("token-stage97-false-identifier-classes", 1, false);
    run("token-stage97-false-delimiter-classes", 1, false);
    run("token-stage97-false-literal-at-EOF", 1, false);
    run("token-stage97-false-comment-newline-success", 1, false);
    run(
        "token-stage97-false-supplementary-identifier-boundary",
        1,
        false,
    );
    run("token-stage97-false-reserved-bare-declaration", 1, false);
}

#[test]
fn java_false_historical_controls() {
    run("false-identifier-boundaries", 1, false);
    run("false-comment-eof", 1, false);
    run("false-bare-declaration", 1, false);
}

#[test]
fn java_null_keyword_branches() {
    run("token-stage97-null-identifier-classes", 1, false);
    run("token-stage97-null-delimiter-classes", 1, false);
    run("token-stage97-null-literal-at-EOF", 1, false);
    run("token-stage97-null-comment-newline-success", 1, false);
    run(
        "token-stage97-null-supplementary-identifier-boundary",
        1,
        false,
    );
    run("token-stage97-null-reserved-bare-declaration", 1, false);
}

#[test]
fn java_null_historical_controls() {
    run("null-identifier-boundaries", 1, false);
    run("null-comment-eof", 1, false);
    run("null-bare-declaration", 1, false);
}
