//! Exercise failed reads, reentry and close through the shared source evaluator.
use pkl_runtime::{
    evaluation::session::{SourceSession, SourceSessionOptions},
    host::{HostPoll, ReadFailure},
    modules::{
        ModuleCompletion, ModuleKey, ModuleKeyKind, ModuleRequestKind, ModuleSourceSpec,
        default_completion, original_file_uri,
    },
    resources::ReadResult,
    value::{ErrorKind, RuntimeError, Value},
};
use std::{fs, path::Path};

fn diagnostic(output: &Path, name: &str, kind: ErrorKind, message: String) {
    fs::write(output.join(format!("{name}.error.bin")), message).unwrap();
    fs::write(
        output.join(format!("{name}.error-class.bin")),
        format!("{kind:?}"),
    )
    .unwrap();
}

#[derive(Default)]
struct Reads {
    first: usize,
    second: usize,
    calls: usize,
}

fn retry(count: &mut usize, value: &str, message: &str) -> Result<ReadResult, ReadFailure> {
    *count += 1;
    if *count == 1 {
        Err(ReadFailure::Io(message.into()))
    } else {
        Ok(ReadResult::Text(value.into()))
    }
}

fn drive(
    session: &mut SourceSession,
    source: &ModuleSourceSpec,
    reads: &mut Reads,
    nested: bool,
) -> Result<String, RuntimeError> {
    for _ in 0..1024 {
        match session.poll(0, 1024) {
            HostPoll::Yielded => continue,
            HostPoll::Ready(result) => {
                let Value::String(value) = result? else {
                    panic!("expected string")
                };
                return Ok(value.to_java_utf8());
            }
            HostPoll::Module { token, request } => {
                let completion = default_completion(&request).unwrap_or_else(|| {
                    let ModuleRequestKind::SelectKey { id, uri, .. } = &request.kind else {
                        panic!("unexpected module operation")
                    };
                    assert_eq!(uri, &source.uri);
                    ModuleCompletion::KeySelected(Ok(ModuleKey {
                        id: *id,
                        uri: uri.clone(),
                        kind: ModuleKeyKind::Host,
                        handle: "fixture".into(),
                    }))
                });
                session.complete_module(&token, completion, 0).unwrap();
            }
            HostPoll::Read { token, uri } => {
                assert!(!nested, "prewarmed nested read missed the cache");
                let result = match uri.as_str() {
                    Some("life:first") => retry(&mut reads.first, "A", "transient first failure"),
                    Some("life:second") => {
                        retry(&mut reads.second, "B", "transient second failure")
                    }
                    Some("life:shared") => {
                        reads.calls += 1;
                        Ok(ReadResult::Text("S".into()))
                    }
                    Some("life:outer") => {
                        reads.calls += 1;
                        session
                            .reenter_evaluation(&token, source.clone(), "shared", 0, None)
                            .unwrap();
                        let inner = drive(session, source, reads, true).unwrap();
                        println!("inner value={inner} reader_calls={}", reads.calls);
                        let HostPoll::Read {
                            token: restored,
                            uri: restored_uri,
                        } = session.poll(0, 1024)
                        else {
                            panic!("outer request not restored")
                        };
                        assert_eq!((restored, restored_uri), (token.clone(), uri));
                        Ok(ReadResult::Text(inner.into()))
                    }
                    _ => panic!("unexpected URI {uri:?}"),
                };
                session.complete_read(&token, result, 0).unwrap();
            }
            other => panic!("unexpected event {other:?}"),
        }
    }
    panic!("probe budget exhausted")
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let path = Path::new(&args[2]);
    let output = Path::new(&args[3]);
    let source = ModuleSourceSpec {
        uri: original_file_uri(path.to_str().unwrap()).unwrap(),
        contents: Some(fs::read_to_string(path).unwrap().as_str().into()),
    };
    let mut session = SourceSession::module_evaluator(SourceSessionOptions::default());
    let mut reads = Reads::default();
    match args[1].as_str() {
        "retry" => {
            for attempt in 1..=4 {
                session
                    .start_evaluation(source.clone(), "result", 0, None)
                    .unwrap();
                let outcome = match drive(&mut session, &source, &mut reads, false) {
                    Ok(value) => format!("ok value={value}"),
                    Err(error) => {
                        diagnostic(
                            output,
                            &format!("attempt-{attempt}"),
                            error.kind,
                            session.format_error(error),
                        );
                        "error".into()
                    }
                };
                println!(
                    "attempt={attempt} outcome={outcome} first_calls={} second_calls={}",
                    reads.first, reads.second
                );
            }
        }
        "reentry" => {
            for (label, query) in [
                ("warmup", "seed"),
                ("outer", "result"),
                ("shared", "shared"),
                ("repeat", "result"),
            ] {
                session
                    .start_evaluation(source.clone(), query, 0, None)
                    .unwrap();
                let value = drive(&mut session, &source, &mut reads, false).unwrap();
                println!("{label} value={value} reader_calls={}", reads.calls);
            }
        }
        _ => panic!("unknown mode"),
    }
    session.close();
    session.close();
    println!("close outcome=ok");
    let error = session
        .start_evaluation(source, "result", 0, None)
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Closed);
    diagnostic(output, "after-close", error.kind, error.to_string());
    println!("after-close outcome=error");
}
