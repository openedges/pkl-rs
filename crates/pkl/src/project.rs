//! PklProject loading and discovery mirroring `org.pkl.core.project.Project`.

use crate::error::{PklError, Result, format_module_host_error};
use crate::settings::PklEvaluatorSettings;
use pkl_host_native::{NativeHost, NativeHostConfig, NativeHostExtensions, path_to_file_uri};
use pkl_runtime::evaluation::frontend::DiagnosticProfile;
use pkl_runtime::evaluation::session::SourceSession;
use pkl_runtime::modules::ModuleSourceSpec;
use pkl_runtime::packages::PackageUri;
use pkl_runtime::packages::project::{
    DeclaredDependenciesTree, DeclaredRemoteDep, PackageSpec, Project as RuntimeProject,
    ProjectDepEntry, ProjectDependenciesManager, ProjectDeps, find_project_dir_with,
};
use pkl_runtime::pkl_binary_decode::decode_lossless as decode_pkl_binary;
use pkl_runtime::value::{ErrorKind, PklString};
use std::path::{Path, PathBuf};

/// Loaded `PklProject` descriptor (`org.pkl.core.project.Project`).
#[derive(Clone, Debug)]
pub struct Project {
    inner: RuntimeProject,
    dependencies_manager: Option<ProjectDependenciesManager>,
}

impl Project {
    /// Loads a `PklProject` file from `project_file` (mirroring `Project.loadFromPath`).
    pub fn load_from_path(project_file: impl AsRef<Path>) -> Result<Self> {
        Self::load_from_path_with_env(project_file, std::env::vars().collect(), Vec::new())
    }

    /// Loads a `PklProject` file with explicit environment variables and external properties.
    pub fn load_from_path_with_env(
        project_file: impl AsRef<Path>,
        environment: Vec<(String, String)>,
        properties: Vec<(String, String)>,
    ) -> Result<Self> {
        let config = NativeHostConfig {
            allowed_modules: Some(
                pkl_runtime::host::security::DEFAULT_ALLOWED_MODULES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            ),
            allowed_resources: Some(
                pkl_runtime::host::security::DEFAULT_ALLOWED_RESOURCES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            ),
            properties,
            environment,
            internal_pkl_binary_eval: true,
            ..Default::default()
        };
        Self::load_from_path_with_host_config(project_file, config, None)
    }

    #[doc(hidden)]
    pub fn load_from_path_with_host_config(
        project_file: impl AsRef<Path>,
        mut config: NativeHostConfig,
        extensions: Option<NativeHostExtensions>,
    ) -> Result<Self> {
        let project_path = project_file.as_ref();
        let abs = if project_path.is_absolute() {
            project_path.to_path_buf()
        } else {
            std::env::current_dir()?.join(project_path)
        };
        let canonical = std::fs::canonicalize(&abs).unwrap_or(abs);
        let project_uri = path_to_file_uri(&canonical).to_java_utf8();

        config.internal_pkl_binary_eval = true;
        let timeout_ms = config.timeout_ms;
        let host = match extensions {
            Some(ext) => NativeHost::with_extensions(config, ext),
            None => NativeHost::new(config),
        }
        .map_err(PklError::configuration)?;
        let mut session = host.new_public_session(DiagnosticProfile::CliBundledSettings);
        let spec = ModuleSourceSpec {
            uri: PklString::from(project_uri.as_str()),
            contents: None,
        };
        let resolved_spec = match host.resolve_module_source_spec(spec) {
            Ok(s) => s,
            Err(err) => {
                let mapped = match &err {
                    pkl_runtime::modules::ModuleHostError::SecurityManagerException { .. } => {
                        PklError::security(format_module_host_error(&err))
                    }
                    pkl_runtime::modules::ModuleHostError::Io(_)
                    | pkl_runtime::modules::ModuleHostError::NotFound => {
                        PklError::io(format_module_host_error(&err))
                    }
                    _ => PklError::evaluation(format_module_host_error(&err)),
                };
                session.close();
                host.close();
                return Err(mapped);
            }
        };
        let eval_res = (|| -> std::result::Result<Vec<u8>, pkl_runtime::value::RuntimeError> {
            let now = if timeout_ms.is_some() {
                host.clock_ms()
            } else {
                session.host_session().last_clock()
            };
            let mut stderr = Vec::new();
            session.start_evaluation_pkl_binary(resolved_spec, "output.value", now, timeout_ms)?;
            let val = host.drive_public_session(&mut session, &mut stderr)?;
            SourceSession::result_bytes(val).map(|b| b.to_vec())
        })();
        let bytes = match eval_res {
            Ok(b) => b,
            Err(err) => {
                let mapped = match err.kind {
                    ErrorKind::Timeout => PklError::timeout(
                        pkl_runtime::host::format_timeout_message(timeout_ms.unwrap_or(0)),
                    ),
                    ErrorKind::Cancelled => PklError::cancelled(err.message.to_java_utf8()),
                    ErrorKind::Closed => PklError::closed(err.message.to_java_utf8()),
                    _ => {
                        let is_security = err.is_security_error();
                        let rendered = session.format_error(err);
                        if is_security {
                            PklError::security(rendered)
                        } else {
                            PklError::evaluation(rendered)
                        }
                    }
                };
                session.close();
                host.close();
                return Err(mapped);
            }
        };
        session.close();
        host.close();

        let decoded = decode_pkl_binary(&bytes)
            .map_err(|err| PklError::decode(format!("Failed to decode PklProject: {err}")))?;
        let mut runtime_project = RuntimeProject::from_decoded_value(&decoded).map_err(|err| {
            PklError::evaluation(format!(
                "Failed to parse PklProject: {}",
                format_module_host_error(&err)
            ))
        })?;
        if let Some(dir) = canonical.parent() {
            runtime_project.project_dir = dir.to_path_buf();
            runtime_project.project_file_uri = project_uri;
            let mut base_uri = path_to_file_uri(dir).to_java_utf8();
            if !base_uri.ends_with('/') {
                base_uri.push('/');
            }
            runtime_project.project_base_uri = base_uri;
        }

        let deps_json_path = runtime_project.project_dir.join("PklProject.deps.json");
        let mut mgr = ProjectDependenciesManager::new(
            runtime_project.declared_dependencies.clone(),
            runtime_project.project_dir.clone(),
        );
        if deps_json_path.is_file() {
            let raw_bytes = pkl_host_native::read_path_nofollow_bounded(&deps_json_path)?;
            let raw = String::from_utf8(raw_bytes).map_err(|err| {
                PklError::io(format!(
                    "I/O error reading `{}`: {err}",
                    deps_json_path.display()
                ))
            })?;
            let deps_uri = mgr.project_deps_file_uri();
            let deps = ProjectDeps::parse(&raw, &deps_uri).map_err(|err| {
                PklError::configuration(format!(
                    "Failed to parse `{}`: {}",
                    deps_json_path.display(),
                    format_module_host_error(&err)
                ))
            })?;
            mgr.initialize_with_deps(deps).map_err(|err| {
                PklError::configuration(format!(
                    "Failed to initialize project dependencies for `{}`: {}",
                    deps_json_path.display(),
                    format_module_host_error(&err)
                ))
            })?;
        }
        let dependencies_manager = Some(mgr);

        Ok(Self {
            inner: runtime_project,
            dependencies_manager,
        })
    }

    /// Walks up from `dir` (bounded by `root_dir` if provided) looking for a `PklProject` file.
    pub fn discover_from_dir(dir: impl AsRef<Path>, root_dir: Option<&Path>) -> Option<PathBuf> {
        find_project_dir_with(dir.as_ref(), root_dir, |p| p.is_file()).map(|d| d.join("PklProject"))
    }

    pub fn project_dir(&self) -> &Path {
        &self.inner.project_dir
    }

    pub fn project_file_uri(&self) -> &str {
        &self.inner.project_file_uri
    }

    pub fn project_base_uri(&self) -> &str {
        &self.inner.project_base_uri
    }

    pub fn package(&self) -> Option<&PackageSpec> {
        self.inner.package.as_ref()
    }

    pub fn evaluator_settings(&self) -> Option<&PklEvaluatorSettings> {
        self.inner
            .resolved_evaluator_settings
            .as_ref()
            .or(self.inner.evaluator_settings.as_ref())
    }

    pub fn tests(&self) -> &[String] {
        &self.inner.tests
    }

    #[doc(hidden)]
    pub fn dependencies_manager(&self) -> Option<&ProjectDependenciesManager> {
        self.dependencies_manager.as_ref()
    }

    #[allow(dead_code)]
    pub(crate) fn runtime_project(&self) -> &RuntimeProject {
        &self.inner
    }
}

/// In-memory project dependency map for configuring `@dep/...` and `projectpackage://`
/// imports on [`crate::EvaluatorBuilder`] or [`crate::AnalyzerBuilder`] without requiring
/// an on-disk `PklProject` / `PklProject.deps.json` pair.
#[derive(Clone, Debug)]
pub struct ProjectDependencies {
    pub(crate) manager: ProjectDependenciesManager,
}

impl ProjectDependencies {
    /// Starts building in-memory project dependencies scoped to `project_dir`.
    pub fn builder(project_dir: impl AsRef<Path>) -> ProjectDependenciesBuilder {
        ProjectDependenciesBuilder {
            project_dir: project_dir.as_ref().to_path_buf(),
            project_base_uri: None,
            local_deps: Vec::new(),
            remote_deps: Vec::new(),
        }
    }

    /// Starts building in-memory project dependencies with an explicit hierarchical
    /// `project_base_uri` (for virtual modules) and local root directory `project_dir`.
    pub fn builder_for_uri(
        project_base_uri: impl Into<String>,
        project_dir: impl AsRef<Path>,
    ) -> ProjectDependenciesBuilder {
        ProjectDependenciesBuilder {
            project_dir: project_dir.as_ref().to_path_buf(),
            project_base_uri: Some(project_base_uri.into()),
            local_deps: Vec::new(),
            remote_deps: Vec::new(),
        }
    }
}

/// Builder for [`ProjectDependencies`].
#[derive(Clone, Debug)]
pub struct ProjectDependenciesBuilder {
    project_dir: PathBuf,
    project_base_uri: Option<String>,
    local_deps: Vec<(String, String, PathBuf)>,
    remote_deps: Vec<(String, String, String)>,
}

impl ProjectDependenciesBuilder {
    /// Registers a local project dependency mapping `@<name>/...` and `projectpackage://...`
    /// for `package_uri` (e.g. `"package://example.com/mylib@1.0.0"`) to `local_dir`
    /// (relative to `project_dir` or absolute).
    pub fn add_local_dependency(
        mut self,
        name: impl Into<String>,
        package_uri: impl Into<String>,
        local_dir: impl AsRef<Path>,
    ) -> Self {
        self.local_deps.push((
            name.into(),
            package_uri.into(),
            local_dir.as_ref().to_path_buf(),
        ));
        self
    }

    /// Registers a pinned remote package dependency mapping `@<name>/...` to `package_uri`
    /// with expected archive `sha256` checksum.
    pub fn add_remote_dependency(
        mut self,
        name: impl Into<String>,
        package_uri: impl Into<String>,
        sha256: impl Into<String>,
    ) -> Self {
        self.remote_deps
            .push((name.into(), package_uri.into(), sha256.into()));
        self
    }

    /// Validates all URIs, dependency names, local paths, and checksums, then builds
    /// [`ProjectDependencies`].
    pub fn build(self) -> Result<ProjectDependencies> {
        let project_dir_raw = self.project_dir.to_str().ok_or_else(|| {
            PklError::configuration("Project directory path must be valid UTF-8.")
        })?;
        if project_dir_raw.is_empty() || project_dir_raw.contains('\0') {
            return Err(PklError::configuration(
                "Project directory path must be non-empty and must not contain NUL bytes.",
            ));
        }

        let abs = if self.project_dir.is_absolute() {
            self.project_dir
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&self.project_dir))
                .unwrap_or(self.project_dir)
        };
        let project_dir = normalize_lexical_path(&abs);
        let mut base_uri = match self.project_base_uri {
            Some(uri) => {
                validate_hierarchical_base_uri(&uri)?;
                uri
            }
            None => path_to_file_uri(&project_dir).to_java_utf8(),
        };
        if !base_uri.ends_with('/') {
            base_uri.push('/');
        }
        let project_file_uri = format!("{base_uri}PklProject");

        let mut seen_names = std::collections::HashSet::with_capacity(
            self.local_deps.len() + self.remote_deps.len(),
        );
        let mut local_dependencies = Vec::with_capacity(self.local_deps.len());
        let mut remote_dependencies = Vec::with_capacity(self.remote_deps.len());
        let mut entries = Vec::with_capacity(self.local_deps.len() + self.remote_deps.len());

        for (name, raw_uri, local_dir) in self.local_deps {
            validate_dependency_name(&name)?;
            if !seen_names.insert(name.clone()) {
                return Err(PklError::configuration(format!(
                    "Duplicate project dependency name `{name}`."
                )));
            }
            let pkg_uri = PackageUri::parse(raw_uri.as_str()).map_err(|err| {
                PklError::configuration(format!(
                    "Invalid local dependency package URI `{raw_uri}` for `{name}`: {}",
                    err.reason()
                ))
            })?;
            let local_dir_str = local_dir.to_str().ok_or_else(|| {
                PklError::configuration(format!(
                    "Local dependency path for `{name}` must be valid UTF-8."
                ))
            })?;
            if local_dir_str.is_empty() || local_dir_str.contains('\0') {
                return Err(PklError::configuration(format!(
                    "Local dependency path for `{name}` must be non-empty and must not contain NUL bytes."
                )));
            }
            let resolved_local = if local_dir.is_absolute() {
                local_dir.clone()
            } else {
                project_dir.join(&local_dir)
            };
            let normalized_local = normalize_lexical_path(&resolved_local);
            let mut local_base = path_to_file_uri(&normalized_local).to_java_utf8();
            if !local_base.ends_with('/') {
                local_base.push('/');
            }
            local_dependencies.push((
                name,
                DeclaredDependenciesTree {
                    project_file_uri: format!("{local_base}PklProject"),
                    package_uri: Some(pkg_uri.clone()),
                    remote_dependencies: Vec::new(),
                    local_dependencies: Vec::new(),
                },
            ));
            let canonical = pkg_uri.to_canonical();
            let entry = ProjectDepEntry::Local {
                uri: pkg_uri.to_project_package_uri().without_checksums(),
                path: local_dir_str.to_string(),
            };
            if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| *k == canonical) {
                *slot = entry;
            } else {
                entries.push((canonical, entry));
            }
        }

        for (name, raw_uri, sha256) in self.remote_deps {
            validate_dependency_name(&name)?;
            if !seen_names.insert(name.clone()) {
                return Err(PklError::configuration(format!(
                    "Duplicate project dependency name `{name}`."
                )));
            }
            let pkg_uri = PackageUri::parse(raw_uri.as_str()).map_err(|err| {
                PklError::configuration(format!(
                    "Invalid remote dependency package URI `{raw_uri}` for `{name}`: {}",
                    err.reason()
                ))
            })?;
            if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(PklError::configuration(format!(
                    "Invalid remote dependency sha256 `{sha256}` for `{name}`: expected 64 hexadecimal characters."
                )));
            }
            if let Some(embedded) = &pkg_uri.sha256
                && !embedded
                    .as_str()
                    .is_some_and(|e| e.eq_ignore_ascii_case(&sha256))
            {
                return Err(PklError::configuration(format!(
                    "Remote dependency sha256 `{sha256}` for `{name}` does not match package URI checksum `{embedded}`."
                )));
            }
            let sha_pkl: PklString = sha256.to_ascii_lowercase().into();
            remote_dependencies.push(DeclaredRemoteDep {
                name,
                package_uri: pkg_uri.clone(),
                sha256: Some(sha_pkl.clone()),
            });
            let canonical = pkg_uri.to_canonical();
            let entry = ProjectDepEntry::Remote {
                uri: pkg_uri.to_project_package_uri().without_checksums(),
                sha256: sha_pkl,
            };
            if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| *k == canonical) {
                *slot = entry;
            } else {
                entries.push((canonical, entry));
            }
        }

        let declared = DeclaredDependenciesTree {
            project_file_uri,
            package_uri: None,
            remote_dependencies,
            local_dependencies,
        };
        let manager =
            ProjectDependenciesManager::with_deps(declared, project_dir, ProjectDeps::new(entries))
                .map_err(|err| {
                    PklError::configuration(format!(
                        "Failed to initialize project dependencies: {}",
                        format_module_host_error(&err)
                    ))
                })?;
        Ok(ProjectDependencies { manager })
    }
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn validate_hierarchical_base_uri(uri: &str) -> Result<()> {
    if uri.is_empty()
        || uri.contains(['\0', '?', '#'])
        || uri.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return Err(PklError::configuration(format!(
            "Invalid project base URI `{uri}`: must be a non-empty hierarchical URI without query, fragment, whitespace, or control characters."
        )));
    }
    let Some((scheme, rest)) = uri.split_once(':') else {
        return Err(PklError::configuration(format!(
            "Invalid project base URI `{uri}`: missing URI scheme."
        )));
    };
    let mut scheme_bytes = scheme.bytes();
    let valid_scheme = scheme_bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && scheme_bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    if !valid_scheme || !rest.starts_with('/') {
        return Err(PklError::configuration(format!(
            "Invalid project base URI `{uri}`: must have a valid RFC 3986 scheme followed by `/`."
        )));
    }
    Ok(())
}

fn validate_dependency_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.starts_with('@')
        || name.contains(['/', '\\', '\0'])
        || name.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return Err(PklError::configuration(format!(
            "Invalid project dependency name `{name}`: must be non-empty, must not start with `@`, and must not contain `/`, `\\`, whitespace, or control characters."
        )));
    }
    Ok(())
}
