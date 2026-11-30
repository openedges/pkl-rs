//! All48 Module.relativePathTo contracts from actual pinned Java0.32.0.
//! Complete raw UTF8/UTF16 status/result/error/Logger comparison; Java cause/process fields remain provenance.
#[path = "support/historical_0_32_0.rs"]
mod historical_0_32_0;
#[path = "support/module_keys.rs"]
mod module_keys;
use pkl_runtime::{modules::ModuleRequestKind, probe::SourceProbe, value::PklString};
use std::{
    fs,
    path::{Path, PathBuf},
};
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/m2-module-relativepath-oracle")
}
fn field(path: &Path, name: &str, actual: &[u16]) -> bool {
    historical_0_32_0::matches_field_at(path, name, actual)
}
fn uri_matches(selected: &PklString, row_uri: &str) -> bool {
    if selected == row_uri {
        return true;
    }
    // Java `URI.equals` treats empty-authority `file:///path` and `file:/path`
    // as equal, which Pkl 0.33.0's `IoUtils.normalizeUri` relies on after `%2F` decoding.
    if let (Some(a), Some(b)) = (
        selected.as_str().and_then(|s| s.strip_prefix("file:///")),
        row_uri.strip_prefix("file:/"),
    ) {
        return !b.starts_with('/') && a == b;
    }
    false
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
    let modules = fs::read_to_string(root().join("modules.index.tsv")).unwrap();
    let source = fs::read_to_string(input.join("module.pkl")).unwrap();
    let uri = fs::read_to_string(input.join("uri.txt")).unwrap();
    let queries = fs::read_to_string(input.join("queries.index.tsv")).unwrap();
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
        for line in queries.lines() {
            let columns = line.split('\t').collect::<Vec<_>>();
            assert_eq!(columns.len(), 3);
            assert_eq!(columns[0], "string");
            let id = columns[1];
            let expected = historical_0_32_0::oracle_0_33_0_row(
                "m2-module-relativepath-oracle",
                program,
                repeat,
                columns[2],
            )
            .unwrap_or_else(|| input.join(format!("repeat-{repeat}")).join(columns[2]));
            let expression = fs::read_to_string(expected.join("expression.bin")).unwrap();
            assert!(field(
                &expected,
                "expression",
                &expression.encode_utf16().collect::<Vec<_>>()
            ));
            let actual_dir = capture_root.as_ref().map(|r| {
                r.join(program)
                    .join(format!("repeat-{repeat}"))
                    .join(columns[2])
            });
            if let Some(p) = &actual_dir {
                fs::create_dir_all(p).unwrap();
            }
            probe
                .evaluate_module_source(&uri, Some(&source), &expression, 0, None)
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
                    let request = probe.module_request(token).unwrap();
                    if let ModuleRequestKind::SelectKey {
                        uri: selected,
                        phase,
                        ..
                    } = &request.kind
                    {
                        let mapped = modules.lines().any(|line| {
                            line.split('\t')
                                .next()
                                .is_some_and(|value| uri_matches(selected, value))
                        });
                        let supported_primary = *phase
                            == pkl_runtime::modules::SelectionPhase::Primary
                            && selected
                                .as_str()
                                .expect("fixture URI must contain Unicode scalar values")
                                .split_once(':')
                                .is_some_and(|(scheme, _)| {
                                    matches!(scheme, "file" | "http" | "https")
                                });
                        if !selected.starts_with("pkl:") && !mapped && !supported_primary {
                            // The Java preconfigured factory chain has no loader
                            // for an unsupported primary URI, even with text.
                            assert_eq!(
                                selected,
                                &pkl_runtime::value::PklString::from(&uri),
                                "unmapped imported module"
                            );
                            probe
                                .complete_module(
                                    token,
                                    pkl_runtime::modules::ModuleCompletion::KeySelected(Err(
                                        pkl_runtime::modules::ModuleHostError::NoLoader,
                                    )),
                                    0,
                                )
                                .unwrap();
                            continue;
                        }
                    }
                    if module_keys::complete_probe(&mut probe, token, 0).unwrap() {
                        continue;
                    }
                    let request = probe.module_request(token).unwrap();
                    let rows = modules
                        .lines()
                        .map(|line| line.split('\t').collect::<Vec<_>>())
                        .collect::<Vec<_>>();
                    match request.kind {
                        ModuleRequestKind::Resolve { original_uri, .. } => {
                            let entry = rows
                                .iter()
                                .find(|row| uri_matches(&original_uri, row[0]))
                                .expect("pinned Java ModuleKey URI");
                            let resolved = if entry[1] == "=" {
                                original_uri.as_str().expect("fixture URI must be scalar")
                            } else {
                                entry[1]
                            };
                            probe
                                .complete_module_resolution(
                                    token,
                                    &original_uri,
                                    resolved,
                                    resolved,
                                    0,
                                )
                                .unwrap();
                        }
                        ModuleRequestKind::ResolveKey { key, .. } => {
                            let entry = rows
                                .iter()
                                .find(|row| uri_matches(&key.uri, row[0]))
                                .expect("pinned Java ModuleKey URI");
                            let resolved = if entry[1] == "=" {
                                key.uri.as_str().expect("fixture URI must be scalar")
                            } else {
                                entry[1]
                            };
                            probe
                                .complete_module_resolution(token, &key.uri, resolved, resolved, 0)
                                .unwrap();
                        }
                        ModuleRequestKind::LoadSource { resolved, .. } => {
                            let entry = rows
                                .iter()
                                .find(|row| uri_matches(&resolved.original_uri, row[0]))
                                .expect("pinned Java synthetic module");
                            let source = fs::read_to_string(root().join(entry[2])).unwrap();
                            probe
                                .complete_module_source(token, &source, entry[3], 0)
                                .unwrap();
                        }
                        other => panic!("unexpected module boundary {other:?}"),
                    }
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
            let event = terminal.expect("bounded Module.relativePathTo query");
            let actual_status = match event.kind {
                "value" => "success\n",
                "error" if event.disposition == Some("language-error") => "error\n",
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
            eprintln!(
                "module-relativepath-row program={program} repeat={repeat} id={id} exact_match={equal}"
            );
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
fn java_main_common() {
    run("main-common", 17, false);
}

#[test]
fn java_main_encoded() {
    run("main-encoded", 8, false);
}

#[test]
fn java_main_authority() {
    run("main-authority", 5, false);
}

#[test]
fn java_main_normalization() {
    run("main-normalization", 4, false);
}

#[test]
fn java_main_escaped_prefix() {
    run("main-escaped-prefix", 3, false);
}

#[test]
fn java_main_query_fragment() {
    run("main-query-fragment", 3, false);
}

#[test]
fn java_main_opaque() {
    run("main-opaque", 2, false);
}

#[test]
fn java_main_opaque_slash() {
    run("main-opaque-slash", 2, false);
}

#[test]
fn java_main_key_identity() {
    run("main-key-identity", 2, false);
}

#[test]
fn java_amend_nonempty_amendment() {
    run("amend-nonempty-amendment", 2, false);
}
