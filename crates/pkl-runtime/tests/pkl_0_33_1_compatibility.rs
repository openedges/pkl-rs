//! Regression tests for Apple Pkl 0.33.2 language, renderer, reference, and version parity.
//!
//! Retains Apple Pkl 0.33.1 regressions alongside current release checks:
//! - `#1990`: YAML block scalar indentation indicator after leading newlines (`|2-` / `|2`, UTF-8 & UTF-16)
//! - `#1993`: Subscript access on unparameterized (`raw`) `List`/`Listing`/`Map`/`Mapping` references
//! - `0.33.2` release/platform/minPklVersion metadata & all 25 stdlib `minPklVersion = "0.33.2"` headers
//!
//! (See `crates/pkl-cli/tests/cli_parity.rs` for `#1981` multi-project `pkl project package`
//! and `#1992` local package dependency glob import analysis.)

#[path = "support/module_keys.rs"]
mod module_keys;

use pkl_runtime::evaluation::frontend::{
    ModuleEvalOptions, ModuleSourceInput, evaluate_module_output_with_host,
};

fn eval_output(source: &str) -> Result<String, String> {
    let input = ModuleSourceInput {
        text: source,
        uri: "file:///pkl_0_33_1_test.pkl",
        inferred_name: "pkl_0_33_1_test",
    };
    let options = ModuleEvalOptions::default();
    let result = evaluate_module_output_with_host(input, &options, module_keys::complete);
    if result.exit_code == 0 {
        Ok(String::from_utf8(result.stdout).expect("utf8 stdout"))
    } else {
        Err(String::from_utf8(result.stderr).expect("utf8 stderr"))
    }
}

// Raw output from the pinned 0.33.2 CLI. The M6 case also executes this
// source against the live oracle across all product backends.
#[test]
fn patch_0_33_2_portable_regressions() {
    let source = include_str!("../../../tests/fixtures/m6/pkl/patch_0_33_2.pkl");
    assert_eq!(
        eval_output(source).unwrap(),
        r#"minimum = List(-9223372036854775808, -9223372036854775808, -9223372036854775808)
emptyArgument = "''"
overflow = true
fields = List("a", "b")
preserved = List("a", "b", "")
emptyMap = "{}"
failedAmendment = "Type constraint `length <= 3` violated. Value: \"long\""
failedDefault = "Type constraint `length <= 3` violated. Value: \"long\""
typeTest = false
"#
    );
}

#[test]
fn pkl_0_33_1_yaml_block_indentation_after_leading_newlines() {
    // Upstream Apple Pkl 0.33.1 (#1990) — exact cases from `yamlRendererStrings.yml.pkl`
    let source = r#"output {
  renderer = new YamlRenderer {}
}

j4 = "\n one"
j5 = "\n\n   one\ntwo"
j6 = "\n   \none"
l1 = "\n   "
l4 = "\n   \n"
allNewlines = "\n\n"
noLeadingSpace = "\none\n two"
"#;
    let out = eval_output(source).expect("YAML rendering should succeed");
    let expected = "\
j4: |2-

   one
j5: |2-


     one
  two
j6: |2-

     
  one
l1: |2-

     
l4: |2

     
allNewlines: |+


noLeadingSpace: |-

  one
   two
";
    assert_eq!(out, expected);

    // Custom indent width (4) + UTF-16 lone surrogate path (`multiline_u16`).
    let custom_indent = r#"output {
  renderer = new YamlRenderer { indentWidth = 4 }
}

indented = "\n foo"
"#;
    assert_eq!(
        eval_output(custom_indent).unwrap(),
        "indented: |4-\n\n     foo\n"
    );

    // Force UTF-16 YAML buffer promotion with an emoji (surrogate pair in UTF-16)
    // and confirm `multiline_u16` also emits the explicit indentation indicator.
    let utf16_source = r#"output {
  renderer = new YamlRenderer {}
}

lead = "\n 😀"
afterNewlines = "\n\n  😀\nbar"
"#;
    assert_eq!(
        eval_output(utf16_source).unwrap(),
        "lead: |2-\n\n   😀\nafterNewlines: |2-\n\n\n    😀\n  bar\n"
    );
}

#[test]
fn pkl_0_33_1_raw_collection_reference_subscripts() {
    // Upstream Apple Pkl 0.33.1 (#1993) — unparameterized List/Listing/Map/Mapping references.
    let source = r#"import "pkl:ref"

class D extends ref.AbstractDomain {
  function renderReference(r) = "${\(r.getData())\(r.getPath().map((it) -> if (it.isProperty) ".\(it.property)" else "[\(it.key)]").join(""))}"
}

local function Ref<T>(data: Any): ref.Reference<D, T> = ref.Reference<D, T>(new D {}, data)

rawListingSubscript = Ref<Listing>(null)[0].foo
rawListSubscript = Ref<List>(null)[1].foo
rawMappingSubscript = Ref<Mapping>(null)["bar"].foo
rawMapSubscript = Ref<Map>(null)[2].foo

output {
  renderer {
    converters {
      [ref.Reference] = (it) -> it.toString()
    }
  }
}
"#;
    let out = eval_output(source).expect("raw collection reference subscripts should succeed");
    let expected = "\
rawListingSubscript = \"${null[0].foo}\"
rawListSubscript = \"${null[1].foo}\"
rawMappingSubscript = \"${null[bar].foo}\"
rawMapSubscript = \"${null[2].foo}\"
";
    assert_eq!(out, expected);

    // Non-Int keys on raw List/Listing must still be rejected (`CANNOT_FIND_MEMBER`).
    for ty in ["Listing", "List"] {
        let bad = format!(
            r#"import "pkl:ref"
class D extends ref.AbstractDomain {{ function renderReference(r) = "" }}
local function Ref<T>(data: Any): ref.Reference<D, T> = ref.Reference<D, T>(new D {{}}, data)
bad = Ref<{ty}>(null)["notAnInt"]
"#
        );
        let err = eval_output(&bad).expect_err("string subscript on raw List/Listing must fail");
        assert!(
            err.contains(&format!(
                "Operator `[]` is not defined for operand types `{ty}` and `String`."
            )),
            "unexpected error for {ty}: {err}"
        );
    }
}

#[test]
fn pkl_0_33_1_release_platform_and_min_version_metadata() {
    let source = r#"@ModuleInfo { minPklVersion = "0.33.2" }
module check0331

import "pkl:release"
import "pkl:platform"

relVer = release.current.version.toString()
relPatch = release.current.version.patch
commitId = release.current.commitId
docUrl = release.current.documentation.homepage
langVer = platform.current.language.version
"#;
    let out = eval_output(source).expect("0.33.2 metadata evaluation should succeed");
    assert!(out.contains("relVer = \"0.33.2\"\n"), "{out}");
    assert!(out.contains("relPatch = 2\n"), "{out}");
    assert!(out.contains("commitId = \"450a411\"\n"), "{out}");
    assert!(
        out.contains("docUrl = \"https://pkl-lang.org/main/0.33/\"\n"),
        "{out}"
    );
    assert!(out.contains("langVer = \"0.33.2\"\n"), "{out}");

    let too_new = r#"@ModuleInfo { minPklVersion = "0.33.3" }
module checkFuture
x = 1
"#;
    let err = eval_output(too_new).expect_err("minPklVersion 0.33.3 must fail on 0.33.2");
    assert!(
        err.contains(
            "Module `checkFuture` requires Pkl version 0.33.3 or higher, but your Pkl version is 0.33.2."
        ),
        "unexpected error: {err}"
    );
}

#[test]
fn pkl_0_33_1_analyze_projects_security_and_dependency_errors_without_unsupported_leak() {
    use pkl_runtime::{
        modules::{
            ModuleCompletion, ModuleHostError, ModuleKey, ModuleKeyKind, ModuleRequestKind,
            ModuleSource, ResolvedModule, ResolvedModuleKey, default_completion,
        },
        probe::SourceProbe,
    };

    for (imported_line, denied_msg) in [
        (
            "import* \"@missing/mods/*.pkl\"\n",
            "Cannot find a dependency named 'missing' in project.",
        ),
        (
            "import \"projectpackage://example.com/unres@1.0.0#/mods/a.pkl\"\n",
            "Did not find a resolved dependency for package `package://example.com/unres@1.0.0`.",
        ),
        (
            "import \"projectpackage://example.com/dep@1.0.0#/escape_link.pkl\"\n",
            "Local package asset path `/escape_link.pkl` escapes package root.",
        ),
    ] {
        let source = "import \"pkl:analyze\"\ng = analyze.importGraph(Set(\"file:///proj/bad.pkl\"))\noutput { text = g.toString() }\n";
        let mut probe = SourceProbe::new_module_evaluator("compact", true, false, false).unwrap();
        probe
            .evaluate_module_source(
                "file:///proj/main.pkl",
                Some(source),
                "output.text",
                0,
                None,
            )
            .unwrap();
        let mut terminal = None;
        for _ in 0..500 {
            let event = probe.poll_text(0, 1000).unwrap();
            match event.kind {
                "yield" => {}
                "module-request" => {
                    let token = event.token.as_deref().unwrap();
                    let request = probe.module_request(token).unwrap();
                    let completion = match &request.kind {
                        ModuleRequestKind::SelectKey { id, uri, .. } => {
                            if uri.starts_with("pkl:") {
                                default_completion(&request).unwrap()
                            } else {
                                ModuleCompletion::KeySelected(Ok(ModuleKey {
                                    id: *id,
                                    uri: uri.clone(),
                                    kind: ModuleKeyKind::Host,
                                    handle: "sel".into(),
                                }))
                            }
                        }
                        ModuleRequestKind::ResolveKey {
                            key,
                            resolved_key_id,
                            ..
                        } => {
                            if key.uri == "file:///proj/bad.pkl" {
                                ModuleCompletion::KeyResolved(Ok(ResolvedModuleKey {
                                    id: *resolved_key_id,
                                    key: key.clone(),
                                    handle: "res".into(),
                                    module: ResolvedModule {
                                        original_uri: key.uri.clone(),
                                        resolved_uri: key.uri.clone(),
                                        source_uri: key.uri.clone(),
                                    },
                                }))
                            } else {
                                ModuleCompletion::KeyResolved(Err(
                                    ModuleHostError::SecurityManagerException {
                                        message: Some(denied_msg.into()),
                                    },
                                ))
                            }
                        }
                        ModuleRequestKind::LoadSource { .. } => {
                            ModuleCompletion::Source(Ok(ModuleSource {
                                text: imported_line.into(),
                                inferred_name: "bad".into(),
                            }))
                        }
                        ModuleRequestKind::ResolveImportUri { authored_uri, .. } => {
                            if authored_uri.starts_with("@missing/") {
                                ModuleCompletion::ImportUri(Err(
                                    ModuleHostError::SecurityManagerException {
                                        message: Some(denied_msg.into()),
                                    },
                                ))
                            } else {
                                default_completion(&request).unwrap()
                            }
                        }
                        _ => default_completion(&request).unwrap(),
                    };
                    probe.complete_module(token, completion, 0).unwrap();
                }
                "error" | "value" => {
                    terminal = Some(event);
                    break;
                }
                other => panic!("unexpected event {other}"),
            }
        }
        let err = terminal.expect("analysis error");
        assert_eq!(err.kind, "error");
        assert_eq!(err.disposition, Some("language-error"));
        let err_text = err
            .error_bytes
            .as_deref()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .or_else(|| err.error.as_deref().map(String::from_utf16_lossy))
            .unwrap_or_default();
        assert!(err_text.contains(denied_msg), "got: {err_text}");
        assert!(
            err_text.contains("at pkl.analyze#importGraph (file:///proj/bad.pkl)")
                && err_text.contains("1 | "),
            "expected offending import frame in bad.pkl, got: {err_text}"
        );
    }
}

#[test]
fn pkl_0_33_1_analyze_glob_error_preserves_import_site_frame() {
    use pkl_runtime::{
        glob::GlobCompletion,
        modules::{
            ModuleCompletion, ModuleHostError, ModuleKey, ModuleKeyKind, ModuleRequestKind,
            ModuleSource, ResolvedModule, ResolvedModuleKey, default_completion,
        },
        probe::SourceProbe,
    };

    // Case 1: invalid glob syntax inside analyzed file (`import* "mods/[unclosed.pkl"`).
    // Case 2: SecurityManagerException returned during glob ListElements.
    for (imported_source, is_security_err, expected_substr) in [
        (
            "// header\nimport* \"mods/[unclosed.pkl\"\n",
            false,
            "Invalid glob pattern",
        ),
        (
            "// header\nimport* \"mods/*.pkl\"\n",
            true,
            "Refusing to load module",
        ),
    ] {
        let source = "import \"pkl:analyze\"\ng = analyze.importGraph(Set(\"file:///proj/glob_bad.pkl\"))\noutput { text = g.toString() }\n";
        let mut probe = SourceProbe::new_module_evaluator("compact", true, false, false).unwrap();
        probe
            .evaluate_module_source(
                "file:///proj/main.pkl",
                Some(source),
                "output.text",
                0,
                None,
            )
            .unwrap();
        let mut terminal = None;
        for _ in 0..500 {
            let event = probe.poll_text(0, 1000).unwrap();
            match event.kind {
                "yield" => {}
                "module-request" => {
                    let token = event.token.as_deref().unwrap();
                    let request = probe.module_request(token).unwrap();
                    let completion = match &request.kind {
                        ModuleRequestKind::SelectKey { id, uri, .. } => {
                            if uri.starts_with("pkl:") {
                                default_completion(&request).unwrap()
                            } else {
                                ModuleCompletion::KeySelected(Ok(ModuleKey {
                                    id: *id,
                                    uri: uri.clone(),
                                    kind: ModuleKeyKind::Host,
                                    handle: "sel".into(),
                                }))
                            }
                        }
                        ModuleRequestKind::ResolveKey {
                            key,
                            resolved_key_id,
                            ..
                        } => ModuleCompletion::KeyResolved(Ok(ResolvedModuleKey {
                            id: *resolved_key_id,
                            key: key.clone(),
                            handle: "res".into(),
                            module: ResolvedModule {
                                original_uri: key.uri.clone(),
                                resolved_uri: key.uri.clone(),
                                source_uri: key.uri.clone(),
                            },
                        })),
                        ModuleRequestKind::LoadSource { .. } => {
                            ModuleCompletion::Source(Ok(ModuleSource {
                                text: imported_source.into(),
                                inferred_name: "glob_bad".into(),
                            }))
                        }
                        _ => default_completion(&request).unwrap(),
                    };
                    probe.complete_module(token, completion, 0).unwrap();
                }
                "glob-request" => {
                    let token = event.token.as_deref().unwrap();
                    let request = probe.glob_request(token).unwrap();
                    let completion = match &request.kind {
                        pkl_runtime::glob::GlobRequestKind::IsGlobbable { .. } => {
                            GlobCompletion::Globbable(Ok(true))
                        }
                        pkl_runtime::glob::GlobRequestKind::IsHierarchical { .. } => {
                            GlobCompletion::Hierarchical(Ok(true))
                        }
                        pkl_runtime::glob::GlobRequestKind::FragmentPaths { .. } => {
                            GlobCompletion::FragmentPaths(Ok(false))
                        }
                        pkl_runtime::glob::GlobRequestKind::ListElements { .. } => {
                            if is_security_err {
                                GlobCompletion::Elements(Err(
                                    pkl_runtime::glob::GlobHostError::Failure(
                                        ModuleHostError::SecurityManagerException {
                                            message: Some(
                                                "Refusing to load module `file:///proj/mods/` because it is denied."
                                                    .into(),
                                            ),
                                        },
                                    ),
                                ))
                            } else {
                                GlobCompletion::Elements(Ok(Vec::new()))
                            }
                        }
                        other => panic!("unexpected glob request: {other:?}"),
                    };
                    probe.complete_glob(token, completion, 0).unwrap();
                }
                "error" | "value" => {
                    terminal = Some(event);
                    break;
                }
                other => panic!("unexpected event {other}"),
            }
        }
        let err = terminal.expect("glob error event");
        assert_eq!(err.kind, "error");
        let err_text = err
            .error_bytes
            .as_deref()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .or_else(|| err.error.as_deref().map(String::from_utf16_lossy))
            .unwrap_or_default();
        assert!(err_text.contains(expected_substr), "got: {err_text}");
        assert!(
            err_text.contains("at pkl.analyze#importGraph (file:///proj/glob_bad.pkl)")
                && err_text.contains("2 | import* "),
            "glob error inside analyze.importGraph must preserve offending import* source frame, got: {err_text}"
        );
        assert!(
            !err_text.contains("analyze.pkl"),
            "glob error must replace external analyze.pkl frame with import* site, got: {err_text}"
        );
        if !is_security_err {
            assert!(
                !err_text.contains("Missing `]`"),
                "analyze.importGraph invalidGlobPattern must omit hint line (VmImportAnalyzer.java:127-131), got: {err_text}"
            );
        }
    }
}

#[test]
fn pkl_0_33_1_local_path_normalization_unc_and_projectpackage_confinement() {
    use pkl_runtime::host::security::SecurityPolicy;
    use pkl_runtime::modules::{
        ModuleCompletion, ModuleHostError, ModuleIdentity, ModuleKey, ModuleKeyId, ModuleKeyKind,
        ModuleRequest, ModuleRequestKind, ResolutionPhase, ResolvedKeyId,
        standard_key_completion_with_policy,
    };
    use pkl_runtime::packages::project::{PklProject, ResolvedProjectDep};
    use pkl_runtime::packages::resolver::{
        PackageHost, file_uri_from_path, get_local_project_file_path, get_stored_source,
        has_element, list_elements, normalize_local_file_path, resolve_package_resource,
        resolve_projectpackage_module, with_package_host,
    };
    use pkl_runtime::packages::zip::ZipArchive;
    use pkl_runtime::value::PklString;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. Fallback `ParentDir` (`..`) normalization preserves leading `..` and clamps at root.
    assert_eq!(
        normalize_local_file_path(Path::new("../../dep/mods/one.pkl")),
        PathBuf::from("../../dep/mods/one.pkl")
    );
    assert_eq!(
        normalize_local_file_path(Path::new("../../dep/../mods/one.pkl")),
        PathBuf::from("../../mods/one.pkl")
    );
    assert_eq!(
        normalize_local_file_path(Path::new("/../foo.pkl")),
        PathBuf::from("/foo.pkl")
    );
    assert_eq!(
        normalize_local_file_path(Path::new("/a/../../b.pkl")),
        PathBuf::from("/b.pkl")
    );
    assert_eq!(
        normalize_local_file_path(Path::new("a/../../b.pkl")),
        PathBuf::from("../b.pkl")
    );

    // 2. Windows verbatim UNC path emits `file://server/share/...` (never `file:////%3F/UNC/...`).
    assert_eq!(
        file_uri_from_path(Path::new(r"\\?\UNC\server\share\dir\mod.pkl")).unwrap(),
        "file://server/share/dir/mod.pkl"
    );
    assert_eq!(
        file_uri_from_path(Path::new("//?/UNC/filesrv/team/a b.pkl")).unwrap(),
        "file://filesrv/team/a%20b.pkl"
    );
    assert_eq!(
        file_uri_from_path(Path::new(r"\\?\C:\workspace\mod.pkl")).unwrap(),
        "file:///C:/workspace/mod.pkl"
    );

    // 3. `resolve_projectpackage_module` rejects `..` escape and `standard_key_completion_with_policy`
    // enforces `allowedModules` + `rootDir` on the resolved `file:///` target.
    struct MockLocalProjectHost {
        project_dir: PathBuf,
        files: BTreeMap<PathBuf, Vec<u8>>,
        read_count: AtomicUsize,
    }
    impl PackageHost for MockLocalProjectHost {
        fn fetch_metadata(
            &self,
            _package: &pkl_runtime::packages::PackageUri,
            _uri: &PklString,
        ) -> Result<Vec<u8>, ModuleHostError> {
            Err(ModuleHostError::NotFound)
        }
        fn fetch_zip(
            &self,
            _package: &pkl_runtime::packages::PackageUri,
            _url: &PklString,
        ) -> Result<Vec<u8>, ModuleHostError> {
            Err(ModuleHostError::NotFound)
        }
        fn read_disk_archive(
            &self,
            _package: &pkl_runtime::packages::PackageUri,
        ) -> Option<ZipArchive> {
            None
        }
        fn write_disk_archive(
            &self,
            _package: &pkl_runtime::packages::PackageUri,
            _metadata_bytes: &[u8],
            _zip_bytes: &[u8],
        ) -> Result<(), ModuleHostError> {
            Ok(())
        }
        fn find_project_dir(&self, _start_dir: &Path) -> Option<PathBuf> {
            Some(self.project_dir.clone())
        }
        fn load_project(&self, project_dir: &Path) -> Result<PklProject, ModuleHostError> {
            let mut deps = BTreeMap::new();
            deps.insert(
                "package://example.com/dep@1".to_string(),
                ResolvedProjectDep {
                    dep_type: "local".to_string(),
                    uri: PklString::from("projectpackage://example.com/dep@1.0.0"),
                    path: Some("../dep".to_string()),
                    sha256: None,
                },
            );
            Ok(PklProject {
                project_dir: project_dir.to_path_buf(),
                dependencies: deps,
                deps_loaded: true,
                ..Default::default()
            })
        }
        fn read_file(&self, path: &Path) -> Result<Vec<u8>, ModuleHostError> {
            self.read_count.fetch_add(1, Ordering::SeqCst);
            self.files
                .get(path)
                .cloned()
                .ok_or(ModuleHostError::NotFound)
        }
        fn list_dir(
            &self,
            _path: &Path,
        ) -> Result<Vec<pkl_runtime::glob::PathElement>, ModuleHostError> {
            Ok(Vec::new())
        }
        fn is_test_mode(&self) -> bool {
            false
        }
    }

    let mut files = BTreeMap::new();
    files.insert(PathBuf::from("/virtual/dep/ok.pkl"), b"x = 1\n".to_vec());
    files.insert(
        PathBuf::from("/virtual/dep/policy_target.pkl"),
        b"y = 2\n".to_vec(),
    );
    files.insert(
        PathBuf::from("/virtual/secret.pkl"),
        b"secret = 42\n".to_vec(),
    );
    let host = Arc::new(MockLocalProjectHost {
        project_dir: PathBuf::from("/virtual/app"),
        files,
        read_count: AtomicUsize::new(0),
    });

    let pkg_host: Arc<dyn PackageHost> = host.clone();
    with_package_host(pkg_host, || {
        // Upstream Apple Pkl 0.33.1 (`LocalDependency.resolveAssetUri`, `Dependency.java:55-60`)
        // clamps `..` at the virtual package root `/` so `/../ok.pkl` and `/sub/../../ok.pkl`
        // resolve cleanly INSIDE `<pkg_root>`, while `/../secret.pkl` resolves to
        // `<pkg_root>/secret.pkl` (NOT `/virtual/secret.pkl`!).
        for clamped_ok in [
            "projectpackage://example.com/dep@1.0.0#/../ok.pkl",
            "projectpackage://example.com/dep@1.0.0#/sub/../../ok.pkl",
        ] {
            let uri = PklString::from(clamped_ok);
            let resolved_path = get_local_project_file_path(&uri)
                .expect("clamped local projectpackage path must resolve inside package root");
            assert_eq!(resolved_path, PathBuf::from("/virtual/dep/ok.pkl"));
            let bytes = resolve_package_resource(&uri).expect("clamped resource must read ok.pkl");
            assert_eq!(bytes, b"x = 1\n");
            let module = resolve_projectpackage_module(&uri).expect("clamped module must resolve");
            assert_eq!(module.resolved_uri, "file:///virtual/dep/ok.pkl");
            assert!(
                has_element(&uri).expect("clamped has_element must succeed"),
                "{clamped_ok} must exist inside package root"
            );
        }
        // Clamped `/../secret.pkl` stays inside `/virtual/dep/secret.pkl` (NotFound) and NEVER
        // reads `/virtual/secret.pkl` outside the package root.
        let clamped_missing =
            PklString::from("projectpackage://example.com/dep@1.0.0#/../secret.pkl");
        assert_eq!(
            get_local_project_file_path(&clamped_missing),
            Some(PathBuf::from("/virtual/dep/secret.pkl"))
        );
        assert!(matches!(
            resolve_package_resource(&clamped_missing),
            Err(ModuleHostError::NotFound)
        ));
        assert!(matches!(
            resolve_projectpackage_module(&clamped_missing),
            Err(ModuleHostError::NotFound)
        ));

        // Reset read counter before security-rejection assertions.
        host.read_count.store(0, Ordering::SeqCst);

        // Malformed subpaths (NUL, backslash, Windows drive prefix) must still fail with
        // SecurityManagerException across ALL 5 local projectpackage resolvers without disk I/O.
        for bad_raw in [
            "projectpackage://example.com/dep@1.0.0#/bad%00.pkl",
            "projectpackage://example.com/dep@1.0.0#/bad%5Cpath.pkl",
            "projectpackage://example.com/dep@1.0.0#/C:/secret.pkl",
        ] {
            let bad_uri = PklString::from(bad_raw);
            for (label, err) in [
                (
                    "module",
                    resolve_projectpackage_module(&bad_uri).unwrap_err(),
                ),
                ("resource", resolve_package_resource(&bad_uri).unwrap_err()),
                ("list_elements", list_elements(&bad_uri).unwrap_err()),
                ("has_element", has_element(&bad_uri).unwrap_err()),
            ] {
                assert!(
                    matches!(err, ModuleHostError::SecurityManagerException { .. }),
                    "{bad_raw} ({label}): expected SecurityManagerException, got {err:?}"
                );
            }
            assert!(
                get_local_project_file_path(&bad_uri).is_none(),
                "{bad_raw}: get_local_project_file_path must reject invalid subpath"
            );
        }
        assert_eq!(host.read_count.load(Ordering::SeqCst), 0);

        // Valid local asset resolves to `file:///virtual/dep/policy_target.pkl`, and
        // `standard_key_completion_with_policy` enforces `rootDir` BEFORE reading or caching!
        let ok_uri = PklString::from("projectpackage://example.com/dep@1.0.0#/policy_target.pkl");
        let req = ModuleRequest {
            id: 1,
            kind: ModuleRequestKind::ResolveKey {
                key: ModuleKey {
                    id: ModuleKeyId(1),
                    uri: ok_uri.clone(),
                    kind: ModuleKeyKind::StandardGenericUrl,
                    handle: PklString::default(),
                },
                resolved_key_id: ResolvedKeyId(1),
                phase: ResolutionPhase::Query,
            },
        };
        let confined_policy = SecurityPolicy::new(
            Some(&["projectpackage:".to_string(), "file:".to_string()]),
            None,
            Some("/virtual/app".to_string()),
        )
        .unwrap();
        let completion = standard_key_completion_with_policy(&req, &confined_policy)
            .expect("standard key completion");
        assert!(
            matches!(
                completion,
                ModuleCompletion::KeyResolved(Err(ModuleHostError::SecurityManagerException {
                    message: Some(ref msg)
                })) if msg.contains("root directory")
            ),
            "expected rootDir denial on resolved local file target, got {completion:?}"
        );
        assert_eq!(
            host.read_count.load(Ordering::SeqCst),
            0,
            "policy denial must block before host.read_file"
        );
        assert!(
            get_stored_source("projectpackage://example.com/dep@1.0.0#/policy_target.pkl")
                .is_none()
                && get_stored_source("file:///virtual/dep/policy_target.pkl").is_none(),
            "policy denial must not populate SOURCE_CACHE"
        );
        // `HasElement` under `standard_key_completion_with_policy` must also enforce policy
        // on both the `projectpackage:` URI and the resolved `file:` target before probing disk.
        let has_req = ModuleRequest {
            id: 2,
            kind: ModuleRequestKind::HasElement {
                key: Some(ModuleKey {
                    id: ModuleKeyId(2),
                    uri: ok_uri.clone(),
                    kind: ModuleKeyKind::StandardGenericUrl,
                    handle: PklString::default(),
                }),
                module: ModuleIdentity {
                    original_uri: ok_uri.clone(),
                    resolved_uri: ok_uri.clone(),
                },
                element_uri: ok_uri,
            },
        };
        let has_completion = standard_key_completion_with_policy(&has_req, &confined_policy)
            .expect("has_element policy completion");
        assert!(
            matches!(
                has_completion,
                ModuleCompletion::HasElement(Err(ModuleHostError::SecurityManagerException {
                    message: Some(ref msg)
                })) if msg.contains("root directory")
            ),
            "expected rootDir denial on HasElement, got {has_completion:?}"
        );
        assert_eq!(
            host.read_count.load(Ordering::SeqCst),
            0,
            "HasElement policy denial must block before probing filesystem"
        );
    });

    // Strict symlink confinement: a symlink inside the local dependency root pointing
    // outside `<pkg_root>` must still be rejected with SecurityManagerException across
    // ALL 5 local projectpackage resolvers without reading the target file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let uniq = format!(
            "pkl_symlink_confine_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let base = std::env::temp_dir().join(uniq);
        let app_dir = base.join("app");
        let dep_dir = base.join("dep");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&dep_dir).unwrap();
        let outside_file = base.join("outside_secret.pkl");
        std::fs::write(&outside_file, b"secret = 99\n").unwrap();
        let link_path = dep_dir.join("escape_link.pkl");
        symlink(&outside_file, &link_path).unwrap();

        let mut symlink_files = BTreeMap::new();
        symlink_files.insert(
            std::fs::canonicalize(&outside_file).unwrap(),
            b"secret = 99\n".to_vec(),
        );
        let symlink_host = Arc::new(MockLocalProjectHost {
            project_dir: app_dir,
            files: symlink_files,
            read_count: AtomicUsize::new(0),
        });
        let pkg_host: Arc<dyn PackageHost> = symlink_host.clone();
        with_package_host(pkg_host, || {
            let escape_uri =
                PklString::from("projectpackage://example.com/dep@1.0.0#/escape_link.pkl");
            for (label, err) in [
                (
                    "module",
                    resolve_projectpackage_module(&escape_uri).unwrap_err(),
                ),
                (
                    "resource",
                    resolve_package_resource(&escape_uri).unwrap_err(),
                ),
                ("list_elements", list_elements(&escape_uri).unwrap_err()),
                ("has_element", has_element(&escape_uri).unwrap_err()),
            ] {
                assert!(
                    matches!(
                        err,
                        ModuleHostError::SecurityManagerException { message: Some(ref m) }
                        if m.contains("escapes package root")
                    ),
                    "symlink {label}: expected escape rejection, got {err:?}"
                );
            }
            assert!(
                get_local_project_file_path(&escape_uri).is_none(),
                "symlink: get_local_project_file_path must reject escape"
            );
            assert_eq!(symlink_host.read_count.load(Ordering::SeqCst), 0);
        });
        let _ = std::fs::remove_dir_all(&base);
    }
}
