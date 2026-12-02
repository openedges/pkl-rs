//! Static module import-graph analysis mirroring `org.pkl.core.{Analyzer, ImportGraph}`.

use crate::error::{PklError, Result, format_analysis_failure};
use crate::frame::{HostFrameTransformerAdapter, StackFrameTransformer};
use crate::http::HttpClient;
use crate::project::Project;
use crate::reader::{ModuleKeyFactory, ModuleKeyFactoryAdapter};
use crate::security::{SecurityManager, SecurityManagerAdapter, StandardSecurityManager};
use crate::settings::TraceMode;
use pkl_host_native::{NativeHost, NativeHostConfig, NativeHostExtensions};
use pkl_runtime::packages::project::ProjectDependenciesManager;
use pkl_runtime::value::PklString;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A single imported module URI in an [`ImportGraph`] (`org.pkl.core.ImportGraph.Import`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Import {
    pub uri: String,
}

/// A single node in an [`ImportGraph`] in canonical Java URI-component sort order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImportNode {
    /// The module's in-language URI.
    pub uri: String,
    /// The module's resolved URI.
    pub resolved_uri: String,
    /// Direct imports declared by this module.
    pub imports: Vec<String>,
}

/// Static import graph returned by [`Analyzer::import_graph`] (`org.pkl.core.ImportGraph`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImportGraph {
    /// Map from each module URI in the graph to the set of URIs it directly imports.
    pub imports: BTreeMap<String, BTreeSet<Import>>,
    /// Map from each module's in-language URI to its resolved URI.
    pub resolved_imports: BTreeMap<String, String>,
    /// Nodes in canonical Java URI-component sort order as produced by `pkl-runtime`.
    pub nodes: Vec<ImportNode>,
}

impl ImportGraph {
    pub(crate) fn from_runtime(raw: pkl_runtime::modules::analyze::ImportGraph) -> Self {
        let mut imports = BTreeMap::new();
        let mut resolved_imports = BTreeMap::new();
        let mut nodes = Vec::with_capacity(raw.nodes.len());
        for node in raw.nodes {
            let uri = node.uri.to_java_utf8();
            let resolved_uri = node.resolved_uri.to_java_utf8();
            let import_uris: Vec<String> =
                node.imports.iter().map(PklString::to_java_utf8).collect();
            let targets: BTreeSet<Import> = import_uris
                .iter()
                .map(|imp| Import { uri: imp.clone() })
                .collect();
            imports.insert(uri.clone(), targets);
            resolved_imports.insert(uri.clone(), resolved_uri.clone());
            nodes.push(ImportNode {
                uri,
                resolved_uri,
                imports: import_uris,
            });
        }
        Self {
            imports,
            resolved_imports,
            nodes,
        }
    }
}

/// Builder for [`Analyzer`] (`org.pkl.core.Analyzer`).
#[derive(Default)]
pub struct AnalyzerBuilder {
    allowed_modules: Option<Vec<String>>,
    allowed_resources: Option<Vec<String>>,
    root_dir: Option<PathBuf>,
    module_paths: Vec<PathBuf>,
    module_cache_dir: Option<PathBuf>,
    project_dependencies: Option<ProjectDependenciesManager>,
    security_manager: Option<Arc<dyn SecurityManager>>,
    frame_transformer: Option<Arc<dyn StackFrameTransformer>>,
    custom_module_factories: Vec<Arc<dyn ModuleKeyFactory>>,
    http_client: Option<HttpClient>,
    trace_mode: TraceMode,
    use_color: bool,
}

impl AnalyzerBuilder {
    pub fn preconfigured() -> Self {
        Self {
            module_cache_dir: pkl_host_native::default_module_cache_dir(),
            ..Default::default()
        }
    }

    pub fn with_allowed_modules(mut self, patterns: Vec<String>) -> Self {
        self.allowed_modules = Some(patterns);
        self
    }

    pub fn with_allowed_resources(mut self, patterns: Vec<String>) -> Self {
        self.allowed_resources = Some(patterns);
        self
    }

    pub fn with_root_dir(mut self, root_dir: Option<PathBuf>) -> Self {
        self.root_dir = root_dir;
        self
    }

    pub fn with_module_paths(mut self, module_paths: Vec<PathBuf>) -> Self {
        self.module_paths = module_paths;
        self
    }

    pub fn with_module_cache_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.module_cache_dir = dir;
        self
    }

    pub fn with_project(mut self, project: &Project) -> Self {
        if let Some(settings) = project.evaluator_settings() {
            if let Some(ref allowed) = settings.allowed_modules {
                self.allowed_modules = Some(allowed.clone());
            }
            if let Some(ref allowed) = settings.allowed_resources {
                self.allowed_resources = Some(allowed.clone());
            }
            if let Some(ref root) = settings.root_dir {
                self.root_dir = Some(PathBuf::from(root));
            }
            if let Some(ref paths) = settings.module_path {
                self.module_paths = paths.iter().map(PathBuf::from).collect();
            }
            if settings.no_cache == Some(true) {
                self.module_cache_dir = None;
            } else if let Some(ref dir) = settings.module_cache_dir {
                self.module_cache_dir = Some(PathBuf::from(dir));
            }
            if let Some(color) = settings.color {
                self.use_color = crate::settings::Color::from(color).has_color();
            }
            if let Some(ref mode) = settings.trace_mode {
                if mode == "pretty" {
                    self.trace_mode = TraceMode::Pretty;
                } else if mode == "compact" {
                    self.trace_mode = TraceMode::Compact;
                }
            }
        }
        self.project_dependencies = project.dependencies_manager().cloned();
        self
    }

    /// Configures in-memory project dependencies (`@dep/...` and `projectpackage://` resolution)
    /// without requiring an on-disk `PklProject` / `PklProject.deps.json` pair.
    pub fn with_project_dependencies(mut self, deps: crate::project::ProjectDependencies) -> Self {
        self.project_dependencies = Some(deps.manager);
        self
    }

    pub fn with_security_manager(mut self, security_manager: Arc<dyn SecurityManager>) -> Self {
        self.security_manager = Some(security_manager);
        self
    }

    pub fn with_stack_frame_transformer(
        mut self,
        transformer: Arc<dyn StackFrameTransformer>,
    ) -> Self {
        self.frame_transformer = Some(transformer);
        self
    }

    pub fn add_module_key_factory(mut self, factory: Arc<dyn ModuleKeyFactory>) -> Self {
        self.custom_module_factories.push(factory);
        self
    }

    pub fn with_http_client(mut self, client: HttpClient) -> Self {
        self.http_client = Some(client);
        self
    }

    pub fn with_trace_mode(mut self, trace_mode: TraceMode) -> Self {
        self.trace_mode = trace_mode;
        self
    }

    pub fn with_color(mut self, use_color: bool) -> Self {
        self.use_color = use_color;
        self
    }

    pub fn build(self) -> Result<Analyzer> {
        let security_for_readers: Option<Arc<dyn SecurityManager>> =
            if !self.custom_module_factories.is_empty() {
                Some(match &self.security_manager {
                    Some(sec) => sec.clone(),
                    None => Arc::new(StandardSecurityManager::new(
                        self.allowed_modules.as_deref(),
                        self.allowed_resources.as_deref(),
                        self.root_dir.clone(),
                    )?),
                })
            } else {
                None
            };
        let config = NativeHostConfig {
            allowed_modules: self.allowed_modules,
            allowed_resources: self.allowed_resources,
            root_dir: self.root_dir,
            module_paths: self.module_paths,
            module_cache_dir: self.module_cache_dir,
            project_dependencies: self.project_dependencies,
            trace_mode: self.trace_mode,
            ..Default::default()
        };
        let mut ext = NativeHostExtensions::default().with_color(self.use_color);
        if let Some(sec) = self.security_manager {
            ext = ext.with_custom_security(Arc::new(SecurityManagerAdapter(sec)));
        }
        if let Some(tf) = self.frame_transformer {
            ext = ext.with_frame_transformer(Arc::new(HostFrameTransformerAdapter(tf)), true);
        }
        if let Some(http) = self.http_client {
            ext = ext.with_http_client(http.inner());
        }
        if let Some(ref security) = security_for_readers {
            for factory in self.custom_module_factories {
                ext = ext.with_custom_module_reader(Arc::new(ModuleKeyFactoryAdapter {
                    factory,
                    security: security.clone(),
                }));
            }
        }
        let host = NativeHost::with_extensions(config, ext).map_err(PklError::configuration)?;
        Ok(Analyzer {
            host,
            closed: AtomicBool::new(false),
        })
    }
}

impl fmt::Debug for AnalyzerBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnalyzerBuilder")
            .field("root_dir", &self.root_dir)
            .field("module_paths", &self.module_paths)
            .field("module_cache_dir", &self.module_cache_dir)
            .field("trace_mode", &self.trace_mode)
            .field("use_color", &self.use_color)
            .finish_non_exhaustive()
    }
}

/// Static Pkl module import analyzer (`org.pkl.core.Analyzer`).
pub struct Analyzer {
    host: NativeHost,
    closed: AtomicBool,
}

impl fmt::Debug for Analyzer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Analyzer")
            .field("closed", &self.closed.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl Analyzer {
    pub fn builder() -> AnalyzerBuilder {
        AnalyzerBuilder::preconfigured()
    }

    /// Analyzes the static import graph reachable from `uris` (`Analyzer.importGraph`).
    pub fn import_graph<I, S>(&self, uris: I) -> Result<ImportGraph>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        if self.closed.load(Ordering::Acquire) {
            return Err(PklError::closed("Analyzer has been closed."));
        }
        let root_uris: Vec<PklString> = uris
            .into_iter()
            .map(|s| PklString::from(s.into()))
            .collect();
        self.host
            .analyze_import_graph(root_uris)
            .map(ImportGraph::from_runtime)
            .map_err(|failure| {
                let msg = format_analysis_failure(&failure);
                if matches!(
                    failure.cause,
                    pkl_runtime::modules::analyze::FailureCause::Host(
                        pkl_runtime::modules::ModuleHostError::SecurityManagerException { .. }
                    )
                ) {
                    PklError::security(msg)
                } else {
                    PklError::evaluation(msg)
                }
            })
    }

    pub fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.host.close();
        }
    }
}

impl Drop for Analyzer {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyzer_returns_closed_error_after_close() {
        let analyzer = Analyzer::builder().build().expect("build analyzer");
        analyzer.close();
        let err = analyzer
            .import_graph(["pkl:base"])
            .expect_err("closed analyzer must fail");
        assert_eq!(err.kind(), crate::PklErrorKind::Closed);
    }

    #[test]
    fn wave1a_analyze_glob_security_and_parity_regressions() {
        use crate::{
            EvaluatorBuilder, ModuleKey, ModuleKeyFactory, ModuleSource, PathElement,
            ProjectDependencies, ResolvedModuleKey, SecurityManager,
        };
        use std::sync::Mutex;

        let base = std::env::temp_dir().join(format!(
            "pkl-w1a-analyzer-glob-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let bracket_dir = base.join("my[1]");
        let decoy_bracket = base.join("my1");
        let brace_dir = base.join("proj{a,b}");
        let decoy_a = base.join("proja");
        let decoy_b = base.join("projb");
        for d in [&bracket_dir, &decoy_bracket, &brace_dir, &decoy_a, &decoy_b] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(bracket_dir.join("main.pkl"), "import* \"*.pkl\"\n").unwrap();
        std::fs::write(bracket_dir.join("sib.pkl"), "x = 1\n").unwrap();
        std::fs::write(decoy_bracket.join("decoy.pkl"), "x = 9\n").unwrap();

        std::fs::write(brace_dir.join("main.pkl"), "import* \"*.pkl\"\n").unwrap();
        std::fs::write(brace_dir.join("inside.pkl"), "x = 2\n").unwrap();
        std::fs::write(decoy_a.join("leak_a.pkl"), "x = 10\n").unwrap();
        std::fs::write(decoy_b.join("leak_b.pkl"), "x = 11\n").unwrap();

        // 1. P1-2: Enclosing `my[1]` directory with `rootDir = my[1]` must succeed without
        //    spurious rootDir escape or matching sibling `my1/`.
        let canon_bracket = bracket_dir.canonicalize().unwrap();
        let bracket_main =
            pkl_host_native::path_to_file_uri(&canon_bracket.join("main.pkl")).to_java_utf8();
        let bracket_sib =
            pkl_host_native::path_to_file_uri(&canon_bracket.join("sib.pkl")).to_java_utf8();
        let analyzer_bracket = Analyzer::builder()
            .with_root_dir(Some(canon_bracket.clone()))
            .build()
            .unwrap();
        let g_bracket = analyzer_bracket
            .import_graph([bracket_main.as_str()])
            .expect("bracketed enclosing dir under rootDir must succeed");
        let imports: Vec<&str> = g_bracket.imports[&bracket_main]
            .iter()
            .map(|i| i.uri.as_str())
            .collect();
        assert!(imports.contains(&bracket_sib.as_str()), "{imports:?}");
        assert!(
            !imports.iter().any(|u| u.contains("decoy.pkl")),
            "{imports:?}"
        );

        // 2. P1-2: Enclosing `proj{a,b}` must NOT brace-expand into `proja/` or `projb/`.
        let canon_brace = brace_dir.canonicalize().unwrap();
        let brace_main =
            pkl_host_native::path_to_file_uri(&canon_brace.join("main.pkl")).to_java_utf8();
        let brace_inside =
            pkl_host_native::path_to_file_uri(&canon_brace.join("inside.pkl")).to_java_utf8();
        let analyzer_default = Analyzer::builder().build().unwrap();
        let g_brace = analyzer_default
            .import_graph([brace_main.as_str()])
            .expect("braced enclosing dir must succeed");
        let imports: Vec<&str> = g_brace.imports[&brace_main]
            .iter()
            .map(|i| i.uri.as_str())
            .collect();
        assert!(imports.contains(&brace_inside.as_str()), "{imports:?}");
        assert!(!imports.iter().any(|u| u.contains("leak_")), "{imports:?}");

        // 3. P2: `[^...]` treats `^` as literal; `[!...]` negates.
        let cc_dir = base.join("cc");
        std::fs::create_dir_all(&cc_dir).unwrap();
        std::fs::write(cc_dir.join("c^.pkl"), "v = 1\n").unwrap();
        std::fs::write(cc_dir.join("c0.pkl"), "v = 2\n").unwrap();
        std::fs::write(cc_dir.join("cz.pkl"), "v = 3\n").unwrap();
        std::fs::write(cc_dir.join("caret.pkl"), "import* \"c[^0].pkl\"\n").unwrap();
        std::fs::write(cc_dir.join("bang.pkl"), "import* \"c[!0].pkl\"\n").unwrap();
        let canon_cc = cc_dir.canonicalize().unwrap();
        let caret_uri =
            pkl_host_native::path_to_file_uri(&canon_cc.join("caret.pkl")).to_java_utf8();
        let bang_uri = pkl_host_native::path_to_file_uri(&canon_cc.join("bang.pkl")).to_java_utf8();
        let g_caret = analyzer_default.import_graph([caret_uri.as_str()]).unwrap();
        let caret_uris: Vec<&str> = g_caret.imports[&caret_uri]
            .iter()
            .map(|i| i.uri.as_str())
            .collect();
        assert_eq!(caret_uris.len(), 2, "{caret_uris:?}");
        assert!(caret_uris.iter().any(|u| u.ends_with("c0.pkl")));
        assert!(caret_uris.iter().any(|u| u.ends_with("c%5E.pkl")));

        let g_bang = analyzer_default.import_graph([bang_uri.as_str()]).unwrap();
        let bang_uris: Vec<&str> = g_bang.imports[&bang_uri]
            .iter()
            .map(|i| i.uri.as_str())
            .collect();
        assert_eq!(bang_uris.len(), 2, "{bang_uris:?}");
        assert!(bang_uris.iter().any(|u| u.ends_with("cz.pkl")));
        assert!(bang_uris.iter().any(|u| u.ends_with("c%5E.pkl")));

        // 4. P2: Literal leaf uses `HasElement`: succeeds with `.pkl`-only allowedModules AND
        //    preserves valid in-`rootDir` symlinks while rejecting escaping symlinks.
        let leaf_dir = base.join("leaf");
        let outside_dir = base.join("outside");
        std::fs::create_dir_all(&leaf_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(leaf_dir.join("target.pkl"), "ok = true\n").unwrap();
        std::fs::write(leaf_dir.join("main.pkl"), "import* \"target.pkl\"\n").unwrap();
        std::fs::write(outside_dir.join("secret.pkl"), "s = 1\n").unwrap();
        let canon_leaf = leaf_dir.canonicalize().unwrap();
        let leaf_main =
            pkl_host_native::path_to_file_uri(&canon_leaf.join("main.pkl")).to_java_utf8();
        let leaf_target =
            pkl_host_native::path_to_file_uri(&canon_leaf.join("target.pkl")).to_java_utf8();
        let analyzer_pkl_only = Analyzer::builder()
            .with_allowed_modules(vec!["^file:///.*\\.pkl$".into(), "pkl:".into()])
            .with_root_dir(Some(canon_leaf.clone()))
            .build()
            .unwrap();
        let g_leaf = analyzer_pkl_only
            .import_graph([leaf_main.as_str()])
            .expect("literal leaf must pass .pkl-only allowedModules via HasElement");
        assert_eq!(
            g_leaf.imports[&leaf_main]
                .iter()
                .map(|i| i.uri.as_str())
                .collect::<Vec<_>>(),
            vec![leaf_target.as_str()]
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                canon_leaf.join("target.pkl"),
                canon_leaf.join("in_link.pkl"),
            )
            .unwrap();
            std::fs::write(canon_leaf.join("sym_ok.pkl"), "import* \"in_link.pkl\"\n").unwrap();
            let sym_ok =
                pkl_host_native::path_to_file_uri(&canon_leaf.join("sym_ok.pkl")).to_java_utf8();
            let sym_in =
                pkl_host_native::path_to_file_uri(&canon_leaf.join("in_link.pkl")).to_java_utf8();
            let g_sym_ok = analyzer_pkl_only
                .import_graph([sym_ok.as_str()])
                .expect("in-rootDir symlink literal leaf must succeed");
            assert_eq!(
                g_sym_ok.imports[&sym_ok]
                    .iter()
                    .map(|i| i.uri.as_str())
                    .collect::<Vec<_>>(),
                vec![sym_in.as_str()]
            );

            std::os::unix::fs::symlink(
                outside_dir.canonicalize().unwrap().join("secret.pkl"),
                canon_leaf.join("out_link.pkl"),
            )
            .unwrap();
            std::fs::write(canon_leaf.join("sym_bad.pkl"), "import* \"out_link.pkl\"\n").unwrap();
            let sym_bad =
                pkl_host_native::path_to_file_uri(&canon_leaf.join("sym_bad.pkl")).to_java_utf8();
            let err = analyzer_pkl_only
                .import_graph([sym_bad.as_str()])
                .expect_err("escaping symlink literal leaf must be denied");
            assert_eq!(err.kind(), crate::PklErrorKind::Security);
        }

        // 5. P2: Leading `..` in `projectpackage://` fragment clamps at virtual package root `/`
        //    per upstream Apple Pkl 0.33.1 `Dependency.java:55-68` (never escaping `pkg_dep`),
        //    while escaping symlinks inside `pkg_dep` still fail confinement.
        let pkg_app = base.join("pkg_app");
        let pkg_dep = base.join("pkg_dep");
        std::fs::create_dir_all(&pkg_app).unwrap();
        std::fs::create_dir_all(&pkg_dep).unwrap();
        std::fs::write(base.join("outside_pkg.pkl"), "secret = true\n").unwrap();
        std::fs::write(pkg_dep.join("one.pkl"), "x = 1\n").unwrap();
        std::fs::write(
            pkg_app.join("clamped_pkg.pkl"),
            "import* \"projectpackage://example.com/a@1.0.0#/../one.pkl\"\n",
        )
        .unwrap();
        std::fs::write(
            pkg_app.join("escape_parent_pkg.pkl"),
            "import* \"projectpackage://example.com/a@1.0.0#/../outside_pkg.pkl\"\n",
        )
        .unwrap();
        let pkg_deps = ProjectDependencies::builder(&pkg_app)
            .add_local_dependency("a", "package://example.com/a@1.0.0", &pkg_dep)
            .build()
            .unwrap();
        let analyzer_pkg = Analyzer::builder()
            .with_project_dependencies(pkg_deps)
            .build()
            .unwrap();
        let clamped_pkg_uri = ModuleSource::path(pkg_app.join("clamped_pkg.pkl"))
            .get_uri()
            .to_string();
        let g_clamped = analyzer_pkg
            .import_graph([clamped_pkg_uri.as_str()])
            .expect("leading .. in projectpackage fragment clamps to package root");
        let canon_dep_one =
            pkl_host_native::path_to_file_uri(&pkg_dep.join("one.pkl").canonicalize().unwrap())
                .to_java_utf8();
        assert_eq!(
            g_clamped
                .resolved_imports
                .get("projectpackage://example.com/a@1.0.0#/../one.pkl")
                .map(String::as_str),
            Some(canon_dep_one.as_str()),
            "leading .. must clamp inside pkg_dep"
        );
        let escape_parent_uri = ModuleSource::path(pkg_app.join("escape_parent_pkg.pkl"))
            .get_uri()
            .to_string();
        let g_escape = analyzer_pkg
            .import_graph([escape_parent_uri.as_str()])
            .expect("clamped glob targeting absent file inside pkg_dep yields empty matches");
        assert!(
            g_escape.imports[&escape_parent_uri].is_empty(),
            "leading .. glob must clamp inside pkg_dep and never match sibling outside_pkg.pkl: {g_escape:?}"
        );
        assert!(
            !g_escape
                .resolved_imports
                .values()
                .any(|v| v.contains("outside_pkg.pkl")),
            "leading .. glob must never resolve outside_pkg.pkl: {g_escape:?}"
        );
        std::fs::write(
            pkg_app.join("escape_direct_pkg.pkl"),
            "import \"projectpackage://example.com/a@1.0.0#/../outside_pkg.pkl\"\n",
        )
        .unwrap();
        let escape_direct_uri = ModuleSource::path(pkg_app.join("escape_direct_pkg.pkl"))
            .get_uri()
            .to_string();
        assert!(
            analyzer_pkg
                .import_graph([escape_direct_uri.as_str()])
                .is_err(),
            "direct leading .. import must never read sibling file outside pkg_dep"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                base.join("outside_pkg.pkl").canonicalize().unwrap(),
                pkg_dep.join("sym_escape.pkl"),
            )
            .unwrap();
            std::fs::write(
                pkg_app.join("sym_escape_pkg.pkl"),
                "import* \"projectpackage://example.com/a@1.0.0#/sym_escape.pkl\"\n",
            )
            .unwrap();
            let sym_escape_uri = ModuleSource::path(pkg_app.join("sym_escape_pkg.pkl"))
                .get_uri()
                .to_string();
            let sym_err = analyzer_pkg
                .import_graph([sym_escape_uri.as_str()])
                .expect_err("escaping symlink inside local projectpackage must fail confinement");
            assert_eq!(sym_err.kind(), crate::PklErrorKind::Security);
        }

        // 6. P2: Invalid glob syntax (cross-`/` braces, nested braces, unclosed `[`, POSIX class,
        //    extglob, bad escapes) rejected cleanly.
        let invalid_patterns = [
            "{sub/a,top}.pkl",
            "{../secret,top}.pkl",
            "{foo{bar}}.pkl",
            "thing[",
            "[[:alpha:]].pkl",
            "?(a|b).pkl",
            "foo\\",
            "\\a.pkl",
        ];
        for (idx, pat) in invalid_patterns.iter().enumerate() {
            let f = canon_cc.join(format!("invalid_{idx}.pkl"));
            std::fs::write(&f, format!("import* #\"{pat}\"#\n")).unwrap();
            let u = pkl_host_native::path_to_file_uri(&f).to_java_utf8();
            assert!(
                analyzer_default.import_graph([u.as_str()]).is_err(),
                "invalid glob pattern `{pat}` must fail"
            );
        }

        // 7. P2: Opaque globbable custom reader receives `scheme:dummy` (relative) / absolute URI
        //    and percent-encodes element names; hierarchical custom `memory:` reader with
        //    `exclusive_hierarchical_scheme` works alongside `pkl:json` standard fast paths.
        struct MemKey {
            uri: String,
            text: String,
            hierarchical: bool,
            globbable: bool,
            list_log: Arc<Mutex<Vec<String>>>,
        }
        impl ModuleKey for MemKey {
            fn uri(&self) -> &str {
                &self.uri
            }
            fn has_hierarchical_uris(&self) -> bool {
                self.hierarchical
            }
            fn is_local(&self) -> bool {
                true
            }
            fn is_globbable(&self) -> bool {
                self.globbable
            }
            fn resolve(&self, _sm: &dyn SecurityManager) -> crate::Result<ResolvedModuleKey> {
                Ok(ResolvedModuleKey::virtual_module(
                    self.uri.clone(),
                    self.text.clone(),
                ))
            }
            fn list_elements(
                &self,
                _sm: &dyn SecurityManager,
                base_uri: &str,
            ) -> crate::Result<Vec<PathElement>> {
                self.list_log.lock().unwrap().push(base_uri.to_string());
                Ok(vec![
                    PathElement::new("item one.pkl", false),
                    PathElement::new("skip.txt", false),
                ])
            }
        }
        struct OpaqueFactory(Arc<Mutex<Vec<String>>>);
        impl ModuleKeyFactory for OpaqueFactory {
            fn create(&self, uri: &str) -> Option<Box<dyn ModuleKey>> {
                if !uri.starts_with("opm:") {
                    return None;
                }
                let text = if uri == "opm:root" {
                    "import* \"opm:item*.pkl\"\n"
                } else {
                    "v = 1\n"
                };
                Some(Box::new(MemKey {
                    uri: uri.to_string(),
                    text: text.to_string(),
                    hierarchical: false,
                    globbable: true,
                    list_log: Arc::clone(&self.0),
                }))
            }
        }
        let op_log = Arc::new(Mutex::new(Vec::new()));
        let op_analyzer = Analyzer::builder()
            .with_allowed_modules(vec!["opm:".into(), "pkl:".into()])
            .add_module_key_factory(Arc::new(OpaqueFactory(Arc::clone(&op_log))))
            .build()
            .unwrap();
        let g_op = op_analyzer.import_graph(["opm:root"]).unwrap();
        assert_eq!(
            g_op.imports["opm:root"]
                .iter()
                .map(|i| i.uri.as_str())
                .collect::<Vec<_>>(),
            vec!["opm:item%20one.pkl"]
        );
        assert_eq!(op_log.lock().unwrap().as_slice(), &["opm:item*.pkl"]);

        struct HierMemoryFactory;
        impl ModuleKeyFactory for HierMemoryFactory {
            fn exclusive_hierarchical_scheme(&self) -> Option<&str> {
                Some("memory")
            }
            fn create(&self, uri: &str) -> Option<Box<dyn ModuleKey>> {
                if !uri.starts_with("memory:") {
                    return None;
                }
                let text = match uri {
                    "memory:/a.pkl" => {
                        "import \"pkl:json\"\nimport \"./b.pkl\"\nres = new JsonRenderer {}.renderValue(new json.Parser {}.parse(\"\\(b.v)\"))\n"
                    }
                    "memory:/b.pkl" => "v = 99\n",
                    _ => return None,
                };
                Some(Box::new(MemKey {
                    uri: uri.to_string(),
                    text: text.to_string(),
                    hierarchical: true,
                    globbable: false,
                    list_log: Arc::new(Mutex::new(Vec::new())),
                }))
            }
        }
        let mut mem_eval = EvaluatorBuilder::preconfigured()
            .with_module_cache_dir(None)
            .with_allowed_modules(vec!["pkl:".into(), "memory:".into(), "repl:".into()])
            .add_module_key_factory(Arc::new(HierMemoryFactory))
            .build()
            .unwrap();
        let rendered = mem_eval
            .evaluate_expression_string(&ModuleSource::uri("memory:/a.pkl"), "res")
            .expect("hierarchical memory: factory with pure_standard_host enabled");
        assert_eq!(rendered.trim(), "99");
        // Second warm call on same cached memory: module also succeeds!
        let rendered2 = mem_eval
            .evaluate_expression_string(&ModuleSource::uri("memory:/a.pkl"), "res")
            .expect("warm cached memory: evaluation");
        assert_eq!(rendered2.trim(), "99");
        mem_eval.close();

        let _ = std::fs::remove_dir_all(&base);
    }
}
