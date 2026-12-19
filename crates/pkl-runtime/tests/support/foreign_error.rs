//! Replay the full pinned Java error protocol independently of ordinary query cases.
use pkl_runtime::{logging::PlatformMetadata, probe::SourceProbe, value::PklString};
use std::fs;

pub(super) fn check(program: &str, id: &str) {
    let suite = super::root();
    let input = suite.join(program);
    let expected = suite
        .parent()
        .unwrap()
        .join("m2-0.33.2-oracle-deltas")
        .join(suite.file_name().unwrap())
        .join(program)
        .join("repeat-0")
        .join(id);
    let source = fs::read_to_string(input.join("module.pkl")).unwrap();
    let uri = fs::read_to_string(input.join("uri.txt")).unwrap();
    let expression = fs::read_to_string(expected.join("expression.bin")).unwrap();
    let mut probe = SourceProbe::new_module_evaluator("compact", true, false, false).unwrap();
    probe.set_platform_metadata(Some(PlatformMetadata {
        os_name: "macOS".into(),
        os_version: "27.3".into(),
        cpu_architecture: "aarch64".into(),
        java_version: "21.0.13.1".into(),
    }));
    probe
        .evaluate_module_source(&uri, Some(&source), &expression, 0, None)
        .unwrap();
    for _ in 0..200_000 {
        probe.collect();
        let event = probe.poll(0, 1).unwrap();
        probe.collect();
        match event.kind {
            "yield" => continue,
            "module-request" => {
                assert!(
                    super::module_keys::complete_probe(
                        &mut probe,
                        event.token.as_deref().unwrap(),
                        0
                    )
                    .unwrap()
                );
            }
            "error" => {
                assert_eq!(event.disposition, Some("oracle-error"), "{id}");
                assert_eq!(
                    fs::read(expected.join("result.status.bin")).unwrap(),
                    b"oracle-error\n"
                );
                for (field, units) in [
                    ("result.stdout", event.value),
                    ("result.stderr", event.error),
                ] {
                    let units = units.unwrap_or_default();
                    assert!(
                        super::field(&expected, field, &units),
                        "{id} {field} UTF-16"
                    );
                    let text = PklString::from_utf16(units).to_java_utf8();
                    assert_eq!(
                        text,
                        fs::read_to_string(expected.join(format!("{field}.bin"))).unwrap(),
                        "{id} {field}"
                    );
                }
                probe.close();
                assert_eq!(probe.collect().slots, 0);
                return;
            }
            other => panic!("{id}: unexpected {other}"),
        }
    }
    panic!("{id}: no terminal event");
}
