//! Development-only ordered calls against one retained VM and module.
use pkl_runtime::evaluation::{
    EvaluationOptions, SequenceDiagnostics, scalar_sequence_with_diagnostics,
};
use pkl_runtime::{logging::PlatformMetadata, source::SourceText};
use std::{fs, path::Path};

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let interpreted = args.get(1).is_some_and(|arg| arg == "--temurin-xint");
    let args = &args[usize::from(interpreted)..];
    assert_eq!(
        args.len(),
        8,
        "[--temurin-xint] os version arch java source expressions output"
    );
    let source = fs::read_to_string(&args[5]).expect("read source");
    let expressions: Vec<_> = fs::read_to_string(&args[6])
        .expect("read expressions")
        .lines()
        .map(SourceText::from)
        .collect();
    let out = Path::new(&args[7]);
    let results = match scalar_sequence_with_diagnostics(
        source.into(),
        "file:///m2-platform.pkl".into(),
        "m2-platform".into(),
        &expressions,
        EvaluationOptions::default(),
        SequenceDiagnostics {
            temurin_interpreter: interpreted,
            platform: Some(PlatformMetadata {
                os_name: args[1].as_str().into(),
                os_version: args[2].as_str().into(),
                cpu_architecture: args[3].as_str().into(),
                java_version: args[4].as_str().into(),
            }),
        },
        |bug, text| (bug, text.to_java_utf8()),
    ) {
        Ok(results) => results,
        Err(error) => {
            fs::write(out.join("setup.stderr.bin"), error.to_java_utf8())
                .expect("write setup error");
            std::process::exit(2);
        }
    };
    for (index, result) in results.into_iter().enumerate() {
        let (status, stdout, stderr, class) = match result {
            Ok(value) => ("success\n", value.to_java_utf8(), String::new(), ""),
            Err((false, error)) => ("error\n", String::new(), error, "org.pkl.core.PklException"),
            Err((true, error)) => (
                "oracle-error\n",
                String::new(),
                error,
                "org.pkl.core.PklBugException",
            ),
        };
        for (channel, bytes) in [
            ("error-class", class.as_bytes()),
            ("status", status.as_bytes()),
            ("stdout", stdout.as_bytes()),
            ("stderr", stderr.as_bytes()),
        ] {
            fs::write(out.join(format!("{index}.{channel}.bin")), bytes)
                .expect("write call capture");
        }
        println!("call={index} completed");
    }
    println!("closed");
}
