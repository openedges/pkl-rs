//! Pinned standard-library source text retained for authored diagnostic frames.
//! Evaluation remains in the shared Rust engine.
use crate::value::RuntimeSource;
use std::sync::{Arc, OnceLock};

#[cfg(target_arch = "wasm32")]
#[inline(never)]
pub(crate) fn decompress_lz(data: &[u8]) -> Vec<u8> {
    let expected = u32::from_le_bytes(data[..4].try_into().expect("lz header")) as usize;
    let mut out = Vec::with_capacity(expected);
    let mut i = 4usize;
    while i < data.len() {
        let tag = data[i];
        i += 1;
        if tag < 128 {
            let n = usize::from(tag) + 1;
            out.extend_from_slice(&data[i..i + n]);
            i += n;
        } else if tag < 192 {
            let b1 = data[i];
            i += 1;
            let len = usize::from((tag >> 4) & 0x03) + 3;
            let off = ((usize::from(tag & 0x0f) << 8) | usize::from(b1)) + 1;
            let start = out.len() - off;
            for k in 0..len {
                let b = out[start + k];
                out.push(b);
            }
        } else {
            let b1 = data[i];
            let b2 = data[i + 1];
            i += 2;
            let off = ((usize::from(tag & 0x3f) << 8) | usize::from(b1)) + 1;
            let len = usize::from(b2) + 3;
            let start = out.len() - off;
            for k in 0..len {
                let b = out[start + k];
                out.push(b);
            }
        }
    }
    out
}

#[cfg(target_arch = "wasm32")]
#[inline(never)]
fn runtime_source_from_lz(
    compressed: &'static [u8],
    uri: &'static str,
    module_name: &'static str,
) -> Arc<RuntimeSource> {
    let text = String::from_utf8(decompress_lz(compressed)).expect("bundled stdlib UTF-8");
    Arc::new(RuntimeSource {
        text: text.into(),
        uri: uri.into(),
        module_name: module_name.into(),
    })
}

macro_rules! define_stdlib_source {
    ($(#[$meta:meta])* $fn_name:ident, $file:literal, $uri:literal, $module_name:literal) => {
        $(#[$meta])*
        pub(crate) fn $fn_name() -> Arc<RuntimeSource> {
            static SOURCE: OnceLock<Arc<RuntimeSource>> = OnceLock::new();
            SOURCE
                .get_or_init(|| {
                    #[cfg(target_arch = "wasm32")]
                    {
                        runtime_source_from_lz(
                            include_bytes!(concat!(env!("OUT_DIR"), "/stdlib/", $file, ".lz")),
                            $uri,
                            $module_name,
                        )
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        Arc::new(RuntimeSource {
                            text: include_str!(concat!("stdlib/", $file)).into(),
                            uri: $uri.into(),
                            module_name: $module_name.into(),
                        })
                    }
                })
                .clone()
        }
    };
}

define_stdlib_source!(analyze, "analyze.pkl", "pkl:analyze", "pkl.analyze");
define_stdlib_source!(reference, "ref.pkl", "pkl:ref", "pkl.ref");
define_stdlib_source!(base, "base.pkl", "pkl:base", "pkl.base");
define_stdlib_source!(test, "test.pkl", "pkl:test", "pkl.test");
define_stdlib_source!(xml, "xml.pkl", "pkl:xml", "pkl.xml");
define_stdlib_source!(pklbinary, "pklbinary.pkl", "pkl:pklbinary", "pkl.pklbinary");
define_stdlib_source!(jsonnet, "jsonnet.pkl", "pkl:jsonnet", "pkl.jsonnet");
define_stdlib_source!(json, "json.pkl", "pkl:json", "pkl.json");
define_stdlib_source!(math, "math.pkl", "pkl:math", "pkl.math");
define_stdlib_source!(net, "net.pkl", "pkl:net", "pkl.net");
define_stdlib_source!(syntax, "syntax.pkl", "pkl:syntax", "pkl.syntax");
define_stdlib_source!(yaml, "yaml.pkl", "pkl:yaml", "pkl.yaml");
define_stdlib_source!(
    /// Exact pinned module; native bindings retain the authored declarations.
    reflect,
    "reflect.pkl",
    "pkl:reflect",
    "pkl.reflect"
);
define_stdlib_source!(
    /// Exact pinned pure-Pkl module; methods and classes compile as authored.
    semver,
    "semver.pkl",
    "pkl:semver",
    "pkl.semver"
);
define_stdlib_source!(
    /// Exact pinned pure-Pkl shell utilities; evaluated through ordinary VM frames.
    shell,
    "shell.pkl",
    "pkl:shell",
    "pkl.shell"
);
define_stdlib_source!(
    /// Unmodified Pkl 0.33.1 authored module; externals use the shared renderer VM.
    protobuf,
    "protobuf.pkl",
    "pkl:protobuf",
    "pkl.protobuf"
);
define_stdlib_source!(
    /// Exact pinned authored declarations; environment-dependent externals are separate bindings.
    evaluator_settings,
    "EvaluatorSettings.pkl",
    "pkl:EvaluatorSettings",
    "pkl.EvaluatorSettings"
);
define_stdlib_source!(
    /// Exact pinned authored declarations; environment-dependent externals are separate bindings.
    project,
    "Project.pkl",
    "pkl:Project",
    "pkl.Project"
);
define_stdlib_source!(
    /// Exact pinned authored declarations; environment-dependent externals are separate bindings.
    platform,
    "platform.pkl",
    "pkl:platform",
    "pkl.platform"
);
define_stdlib_source!(
    /// Exact pinned authored declarations; environment-dependent externals are separate bindings.
    release,
    "release.pkl",
    "pkl:release",
    "pkl.release"
);
define_stdlib_source!(
    /// Exact pinned authored declarations; Benchmark runner module.
    benchmark,
    "Benchmark.pkl",
    "pkl:Benchmark",
    "pkl.Benchmark"
);
define_stdlib_source!(
    /// Exact pinned pure-Pkl CLI command schema; evaluated through ordinary VM frames.
    command,
    "Command.pkl",
    "pkl:Command",
    "pkl.Command"
);
define_stdlib_source!(
    /// Exact pinned pure-Pkl Pkldoc package descriptor template.
    doc_package_info,
    "DocPackageInfo.pkl",
    "pkl:DocPackageInfo",
    "pkl.DocPackageInfo"
);
define_stdlib_source!(
    /// Exact pinned pure-Pkl Pkldoc website descriptor template.
    docsite_info,
    "DocsiteInfo.pkl",
    "pkl:DocsiteInfo",
    "pkl.DocsiteInfo"
);
define_stdlib_source!(
    /// Exact pinned pure-Pkl settings template.
    settings,
    "settings.pkl",
    "pkl:settings",
    "pkl.settings"
);

#[cfg(test)]
mod tests {
    #[test]
    fn all_25_bundled_stdlib_sources_match_the_pinned_checkout() {
        let stdlib_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../external/pkl/stdlib");
        let bundled: &[(&str, &[u8])] = &[
            ("analyze.pkl", include_bytes!("stdlib/analyze.pkl")),
            ("base.pkl", include_bytes!("stdlib/base.pkl")),
            ("Benchmark.pkl", include_bytes!("stdlib/Benchmark.pkl")),
            ("Command.pkl", include_bytes!("stdlib/Command.pkl")),
            (
                "DocPackageInfo.pkl",
                include_bytes!("stdlib/DocPackageInfo.pkl"),
            ),
            ("DocsiteInfo.pkl", include_bytes!("stdlib/DocsiteInfo.pkl")),
            (
                "EvaluatorSettings.pkl",
                include_bytes!("stdlib/EvaluatorSettings.pkl"),
            ),
            ("json.pkl", include_bytes!("stdlib/json.pkl")),
            ("jsonnet.pkl", include_bytes!("stdlib/jsonnet.pkl")),
            ("math.pkl", include_bytes!("stdlib/math.pkl")),
            ("net.pkl", include_bytes!("stdlib/net.pkl")),
            ("pklbinary.pkl", include_bytes!("stdlib/pklbinary.pkl")),
            ("platform.pkl", include_bytes!("stdlib/platform.pkl")),
            ("Project.pkl", include_bytes!("stdlib/Project.pkl")),
            ("protobuf.pkl", include_bytes!("stdlib/protobuf.pkl")),
            ("ref.pkl", include_bytes!("stdlib/ref.pkl")),
            ("reflect.pkl", include_bytes!("stdlib/reflect.pkl")),
            ("release.pkl", include_bytes!("stdlib/release.pkl")),
            ("semver.pkl", include_bytes!("stdlib/semver.pkl")),
            ("settings.pkl", include_bytes!("stdlib/settings.pkl")),
            ("shell.pkl", include_bytes!("stdlib/shell.pkl")),
            ("syntax.pkl", include_bytes!("stdlib/syntax.pkl")),
            ("test.pkl", include_bytes!("stdlib/test.pkl")),
            ("xml.pkl", include_bytes!("stdlib/xml.pkl")),
            ("yaml.pkl", include_bytes!("stdlib/yaml.pkl")),
        ];
        assert_eq!(bundled.len(), 25);
        let mut expected_modules: Vec<String> = bundled
            .iter()
            .map(|(file, _)| format!("pkl:{}", file.strip_suffix(".pkl").unwrap()))
            .collect();
        expected_modules.sort_by_key(|name| name.to_ascii_lowercase());
        let listed_modules: Vec<&str> = include_str!("stdlib/modules.txt").lines().collect();
        assert_eq!(
            listed_modules,
            expected_modules
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        );
        for (file, bytes) in bundled {
            let path = stdlib_dir.join(file);
            assert_eq!(
                *bytes,
                std::fs::read(&path)
                    .unwrap_or_else(|e| panic!("pinned {file} is available: {e}"))
                    .as_slice(),
                "bundled stdlib/{file} drifted from external/pkl/stdlib/{file}"
            );
        }
        // Verify upstream stdlib contains no additional .pkl module beyond the 23 + doc-package-info.pkl.
        let mut upstream_pkl: Vec<String> = std::fs::read_dir(&stdlib_dir)
            .expect("pinned external/pkl/stdlib directory")
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().into_string().ok()?;
                name.ends_with(".pkl").then_some(name)
            })
            .collect();
        upstream_pkl.sort();
        let mut expected_files: Vec<String> = bundled
            .iter()
            .map(|(file, _)| (*file).to_owned())
            .chain(std::iter::once("doc-package-info.pkl".to_owned()))
            .collect();
        expected_files.sort();
        assert_eq!(upstream_pkl, expected_files);
    }
}
