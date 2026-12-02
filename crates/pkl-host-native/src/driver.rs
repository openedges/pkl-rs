//! Unified `NativeHost` evaluation & static import-analysis driver wiring:
//! - Configurable `SecurityPolicy` + `NativeFs` (`rootDir`, symlinks, `O_NOFOLLOW`, `jar:file:`, UNC)
//! - `NativeModulePathResolver` (`modulepath:`, `jar:file:` roundtrip, `...` triple-dot)
//! - `NativeHttpClient` (`http:`, `https:`, rewrites, headers, 20-hop redirect, proxy, CA certs)
//! - Track B `ExternalReaderRegistry` (`0x26`–`0x32` external module & resource reader subprocesses)
//! - Track C session-owned `PackageResolver` + `ProjectDependenciesManager` (`package:`, `projectpackage:`, `@dep/...`)
//! - `env:` & `prop:` scalar reads
//! - Real monotonic `Instant` clock, timeout watchdog, `CancelFlag` abort, and `close()`/`Drop` cleanup.

use crate::certs::CaCertSource;
use crate::fs::{
    NativeFs, canonicalize_root_dir, file_uri_to_path, open_file_nofollow, path_to_file_uri,
};
use crate::http::{CancelFlag, NativeHttpClient, ScopedEvalCancel};
use crate::modulepath::{
    NativeModulePathResolver, read_generic_jar_resource, resolve_generic_jar_module,
};
use crate::package_host::{DiskPackageCache, NativePackageTransport};
use pkl_runtime::evaluation::frontend::{
    DiagnosticProfile, FrontendPhase, LosslessModuleSourceInput, ModuleEvalOptions,
    ModuleOutputResult, ModuleSourceInput,
};
use pkl_runtime::evaluation::session::{SourceSession, SourceSessionOptions};
use pkl_runtime::external_reader::{
    DEFAULT_CLOSE_TIMEOUT, ExternalReaderConfig, ExternalReaderRegistry,
    NativeExternalReaderProcess,
};
use pkl_runtime::glob::{
    GlobCompletion, GlobHostError, GlobReader, GlobRequest, GlobRequestKind, PathElement,
    ResourceReader, configured_completion_with_policy,
    unsupported_completion as unsupported_glob_completion,
};
use pkl_runtime::host::http::HttpClientConfig;
use pkl_runtime::host::security::SecurityPolicy;
use pkl_runtime::host::{
    HostPoll, HostSession, IoFailure, ReadFailure, format_timeout_message,
    try_configured_scalar_read_with_policy,
};
use pkl_runtime::logging::{FrameTransformer, LogDelivery, LogFrame, LogLevel, TraceMode};
use pkl_runtime::modules::analyze::{
    AnalysisFailure, AnalysisPoll, ImportGraph, ImportGraphAnalysis,
};
use pkl_runtime::modules::{
    ModuleCapabilities, ModuleCompletion, ModuleHostError, ModuleKey, ModuleKeyId, ModuleKeyKind,
    ModuleRequest, ModuleRequestKind, ModuleSource, ModuleSourceSpec, ResolvedModule,
    ResolvedModuleKey, default_completion, standard_key_completion_with_policy,
};
use pkl_runtime::packages::http::PackageTransport;
use pkl_runtime::packages::project::{
    DEFAULT_EDITOR_URL_SCHEME, ProjectDepEntry, ProjectDependenciesManager,
};
use pkl_runtime::packages::resolver::{
    PackageResolver, file_uri_from_path, percent_encode_fragment,
};
use pkl_runtime::packages::{PackageAssetUri, PackageUriError, PackageUriFailure};
use pkl_runtime::resources::{ReadResult, Resource};
use pkl_runtime::source::SourceText;
use pkl_runtime::value::{ErrorKind, PklString, RuntimeError, Value};
use pkl_runtime::vm::ReadRequest;
use std::collections::{BTreeMap, BinaryHeap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// Configuration for constructing a [`NativeHost`].
#[derive(Clone, Debug)]
pub struct NativeHostConfig {
    pub allowed_modules: Option<Vec<String>>,
    pub allowed_resources: Option<Vec<String>>,
    pub root_dir: Option<PathBuf>,
    pub module_paths: Vec<PathBuf>,
    pub http: HttpClientConfig,
    pub ca_certs: CaCertSource,
    pub properties: Vec<(String, String)>,
    pub environment: Vec<(String, String)>,
    pub timeout_ms: Option<u64>,
    pub external_module_schemes: Vec<String>,
    pub external_resource_schemes: Vec<String>,
    pub external_module_readers: BTreeMap<String, ExternalReaderConfig>,
    pub external_resource_readers: BTreeMap<String, ExternalReaderConfig>,
    pub module_cache_dir: Option<PathBuf>,
    pub project_dependencies: Option<ProjectDependenciesManager>,
    pub test_mode: bool,
    pub trace_mode: TraceMode,
    pub power_assertions: bool,
    pub editor_url_scheme: String,
    /// When true (used exclusively when evaluating `settings.pkl` / `PklProject` into
    /// `pkl-binary`), `pkl:base#Module.output.renderer`'s internal `read?("prop:pkl.outputFormat")`
    /// resolves to `"pkl-binary"` without relaxing `SETTINGS_ALLOWED_RESOURCES` or user
    /// `--allowed-resources` for the evaluated module itself.
    pub internal_pkl_binary_eval: bool,
}

impl Default for NativeHostConfig {
    fn default() -> Self {
        Self {
            allowed_modules: None,
            allowed_resources: None,
            root_dir: None,
            module_paths: Vec::new(),
            http: HttpClientConfig::default(),
            ca_certs: CaCertSource::bundled_default(),
            properties: Vec::new(),
            environment: Vec::new(),
            timeout_ms: None,
            external_module_schemes: Vec::new(),
            external_resource_schemes: Vec::new(),
            external_module_readers: BTreeMap::new(),
            external_resource_readers: BTreeMap::new(),
            module_cache_dir: None,
            project_dependencies: None,
            test_mode: false,
            trace_mode: TraceMode::Compact,
            power_assertions: true,
            editor_url_scheme: DEFAULT_EDITOR_URL_SCHEME.to_string(),
            internal_pkl_binary_eval: false,
        }
    }
}

/// Custom log sink for `trace()` and `warn()` messages emitted during evaluation.
pub trait HostLogger: Send + Sync {
    fn log(&self, level: LogLevel, message: &PklString, frame: &LogFrame);
}

/// Custom stack-frame transformer applied to diagnostic and log stack frames.
pub trait HostFrameTransformer: Send + Sync {
    fn transform(&self, frame: LogFrame) -> LogFrame;
}

/// Custom security manager hook overriding default `SecurityPolicy` checks.
pub trait CustomSecurityChecker: Send + Sync {
    fn check_resolve_module(&self, uri: &PklString) -> Result<(), PklString>;
    fn check_import_module(
        &self,
        importing_module: &PklString,
        imported_module: &PklString,
    ) -> Result<(), PklString>;
    fn check_read_resource(&self, resource: &PklString) -> Result<(), PklString>;
    fn check_resolve_resource(&self, resource: &PklString) -> Result<(), PklString> {
        self.check_read_resource(resource)
    }
}

/// Custom in-process or remote (e.g. `pkl server` client) module key factory/reader.
pub trait CustomModuleReader: Send + Sync {
    /// Returns `true` if this reader claims the given URI during `SelectKey`.
    fn matches_uri(&self, uri: &PklString) -> bool;
    /// Whether URIs under this reader are hierarchical (support relative imports/reads).
    fn is_hierarchical(&self, uri: &PklString) -> bool;
    /// Whether modules under this reader are local (for import trust checks).
    fn is_local(&self, _uri: &PklString) -> bool {
        false
    }
    /// Whether this reader supports glob imports/reads (`import*`).
    fn is_globbable(&self, _uri: &PklString) -> bool {
        false
    }
    /// Whether resolved modules are cached by the evaluator (default `true`).
    fn is_cached(&self, _uri: &PklString) -> bool {
        true
    }
    /// Whether this reader stores asset paths in URI fragments (like `package:`).
    fn has_fragment_paths(&self, _uri: &PklString) -> bool {
        false
    }
    /// Resolves a module URI and loads its source text. Security checks have already run.
    fn resolve_module(
        &self,
        uri: &PklString,
    ) -> Result<(ResolvedModule, ModuleSource), ModuleHostError>;
    /// Checks whether a module element exists at `element_uri` (used by `...` and globbing).
    fn has_element(&self, _element_uri: &PklString) -> Result<bool, ModuleHostError> {
        Ok(false)
    }
    /// Lists child elements under `base_uri` when `is_globbable` returns `true`.
    fn list_elements(&self, _base_uri: &PklString) -> Result<Vec<PathElement>, ModuleHostError> {
        Err(ModuleHostError::Unsupported(
            "Module reader does not support listElements.".into(),
        ))
    }
    /// Returns the exclusive bare RFC 3986 non-built-in URI scheme claimed by this reader
    /// (e.g. `"memory"`, without a trailing `:`), if this reader matches ONLY URIs of that single
    /// scheme, is hierarchical (`is_hierarchical() == true`), and does NOT store module paths in
    /// URI fragments (`has_fragment_paths() == false`).
    ///
    /// Returning `Some(scheme)` (where `scheme` is a valid RFC 3986 scheme name and not a
    /// built-in scheme such as `file` or `pkl`) allows [`NativeHost`] to keep built-in
    /// standard-scheme fast paths enabled alongside this reader. Defaults to `None`
    /// (conservative: an arbitrary `matches_uri` predicate could intercept specific `file:///`
    /// or `pkl:` URIs).
    fn exclusive_hierarchical_custom_scheme(&self) -> Option<&str> {
        None
    }
    /// Optional cleanup hook invoked by [`NativeHost::close`].
    fn close(&self) {}
}

/// Custom in-process or remote (e.g. `pkl server` client) resource reader.
pub trait CustomResourceReader: Send + Sync {
    /// URI scheme without trailing `:` (matched case-insensitively).
    fn scheme(&self) -> &str;
    /// Whether URIs under this scheme are hierarchical.
    fn has_hierarchical_uris(&self) -> bool {
        false
    }
    /// Whether this reader supports glob reads (`read*`).
    fn is_globbable(&self) -> bool {
        false
    }
    /// Reads the resource at `uri`. Return `Ok(ReadResult::Missing)` if absent.
    fn read(&self, uri: &PklString) -> Result<ReadResult, ReadFailure>;
    /// Checks whether a resource element exists at `uri`.
    fn has_element(&self, uri: &PklString) -> Result<bool, ModuleHostError> {
        match self.read(uri) {
            Ok(ReadResult::Missing) => Ok(false),
            Ok(_) => Ok(true),
            Err(err) => Err(read_failure_to_module_err(err)),
        }
    }
    /// Lists child elements under `base_uri` when `is_globbable` returns `true`.
    fn list_elements(&self, _base_uri: &PklString) -> Result<Vec<PathElement>, ModuleHostError> {
        Err(ModuleHostError::Unsupported(
            "Resource reader does not support listElements.".into(),
        ))
    }
    /// Optional cleanup hook invoked by [`NativeHost::close`].
    fn close(&self) {}
}

/// Optional M5 extensions passed to [`NativeHost::with_extensions`].
///
/// Kept separate from [`NativeHostConfig`] so existing M4 callers remain source-compatible.
#[derive(Default)]
pub struct NativeHostExtensions {
    pub use_color: bool,
    pub output_format: Option<String>,
    pub logger: Option<Arc<dyn HostLogger>>,
    pub frame_transformer: Option<Arc<dyn HostFrameTransformer>>,
    pub skip_default_frame_transform: bool,
    pub custom_security: Option<Arc<dyn CustomSecurityChecker>>,
    pub custom_module_readers: Vec<Arc<dyn CustomModuleReader>>,
    pub custom_resource_readers: Vec<Arc<dyn CustomResourceReader>>,
    pub http_client: Option<Arc<NativeHttpClient>>,
    pub cancel_flag: Option<Arc<CancelFlag>>,
    pub cpu_profiler: Option<Arc<crate::profiler::CpuProfiler>>,
    pub extra_allowed_module_schemes: Vec<String>,
    pub extra_allowed_resource_schemes: Vec<String>,
}

impl fmt::Debug for NativeHostExtensions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeHostExtensions")
            .field("use_color", &self.use_color)
            .field("output_format", &self.output_format)
            .field("has_logger", &self.logger.is_some())
            .field("has_frame_transformer", &self.frame_transformer.is_some())
            .field(
                "skip_default_frame_transform",
                &self.skip_default_frame_transform,
            )
            .field("has_custom_security", &self.custom_security.is_some())
            .field(
                "custom_module_readers_count",
                &self.custom_module_readers.len(),
            )
            .field(
                "custom_resource_readers_count",
                &self.custom_resource_readers.len(),
            )
            .field("has_shared_http_client", &self.http_client.is_some())
            .field(
                "extra_allowed_module_schemes",
                &self.extra_allowed_module_schemes,
            )
            .field(
                "extra_allowed_resource_schemes",
                &self.extra_allowed_resource_schemes,
            )
            .finish()
    }
}

impl NativeHostExtensions {
    pub fn with_color(mut self, use_color: bool) -> Self {
        self.use_color = use_color;
        self
    }

    pub fn with_output_format(mut self, output_format: impl Into<String>) -> Self {
        self.output_format = Some(output_format.into());
        self
    }

    pub fn with_logger(mut self, logger: Arc<dyn HostLogger>) -> Self {
        self.logger = Some(logger);
        self
    }

    pub fn with_frame_transformer(
        mut self,
        transformer: Arc<dyn HostFrameTransformer>,
        skip_default: bool,
    ) -> Self {
        self.frame_transformer = Some(transformer);
        self.skip_default_frame_transform = skip_default;
        self
    }

    pub fn with_custom_security(mut self, checker: Arc<dyn CustomSecurityChecker>) -> Self {
        self.custom_security = Some(checker);
        self
    }

    pub fn with_custom_module_reader(mut self, reader: Arc<dyn CustomModuleReader>) -> Self {
        self.custom_module_readers.push(reader);
        self
    }

    pub fn with_custom_resource_reader(mut self, reader: Arc<dyn CustomResourceReader>) -> Self {
        self.custom_resource_readers.push(reader);
        self
    }

    pub fn with_http_client(mut self, client: Arc<NativeHttpClient>) -> Self {
        self.http_client = Some(client);
        self
    }

    pub fn with_cancel_flag(mut self, flag: Arc<CancelFlag>) -> Self {
        self.cancel_flag = Some(flag);
        self
    }

    pub fn with_cpu_profiler(mut self, profiler: Arc<crate::profiler::CpuProfiler>) -> Self {
        self.cpu_profiler = Some(profiler);
        self
    }
}

/// Summary of cancelled/cleaned-up Host tokens observed on termination.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub cancelled_reads: Vec<String>,
    pub cancelled_modules: Vec<String>,
    pub cancelled_globs: Vec<String>,
    pub http_closed: bool,
    pub modulepath_closed: bool,
    pub external_readers_closed: bool,
}

/// Loaded primary module payload ready for `SourceSession` compilation.
#[derive(Clone, Debug)]
pub struct PrimaryModuleSource {
    pub original_uri: PklString,
    pub resolved_uri: PklString,
    pub text: SourceText,
    pub inferred_name: PklString,
}

/// Streaming multi-file output outcome matching `CliEvaluator.writeMultipleFileOutput`.
pub enum NativeStreamingOutputFilesOutcome<E> {
    Ok { stderr: Vec<u8> },
    EvalFailure(ModuleOutputResult),
    ConsumerError { error: E, stderr: Vec<u8> },
}

struct WatchdogGateState {
    stopped: bool,
    firing: bool,
    cancel_done: bool,
}

struct WatchdogGate {
    state: Mutex<WatchdogGateState>,
    cvar: Condvar,
}

impl WatchdogGate {
    fn new() -> Self {
        Self {
            state: Mutex::new(WatchdogGateState {
                stopped: false,
                firing: false,
                cancel_done: false,
            }),
            cvar: Condvar::new(),
        }
    }

    fn mark_cancel_done(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.cancel_done = true;
        self.cvar.notify_all();
    }

    fn stop_and_wait(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.stopped = true;
        while st.firing && !st.cancel_done {
            st = self.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }
}

struct CancelDoneGuard(Arc<WatchdogGate>);

impl Drop for CancelDoneGuard {
    fn drop(&mut self) {
        self.0.mark_cancel_done();
    }
}

struct WatchdogEntry {
    deadline: Instant,
    token: u64,
    timed_out: Arc<AtomicBool>,
    cancel_flag: Arc<CancelFlag>,
    external_readers: Arc<ExternalReaderRegistry>,
    gate: Arc<WatchdogGate>,
}

impl PartialEq for WatchdogEntry {
    fn eq(&self, other: &Self) -> bool {
        self.deadline == other.deadline && self.token == other.token
    }
}

impl Eq for WatchdogEntry {}

impl PartialOrd for WatchdogEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for WatchdogEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Min-heap: earliest deadline is popped first.
        other
            .deadline
            .cmp(&self.deadline)
            .then_with(|| other.token.cmp(&self.token))
    }
}

struct TimerWheelState {
    next_token: u64,
    heap: BinaryHeap<WatchdogEntry>,
    active_tokens: HashSet<u64>,
}

struct SharedTimerWheel {
    lock: Mutex<TimerWheelState>,
    cvar: Condvar,
}

impl SharedTimerWheel {
    fn global() -> &'static Arc<Self> {
        static WHEEL: OnceLock<Arc<SharedTimerWheel>> = OnceLock::new();
        WHEEL.get_or_init(Self::spawn_new)
    }

    fn spawn_new() -> Arc<Self> {
        let wheel = Arc::new(Self {
            lock: Mutex::new(TimerWheelState {
                next_token: 1,
                heap: BinaryHeap::new(),
                active_tokens: HashSet::new(),
            }),
            cvar: Condvar::new(),
        });
        let bg = Arc::clone(&wheel);
        let _ = thread::Builder::new()
            .name("pkl-timeout-wheel".into())
            .spawn(move || Self::run_loop(bg));
        wheel
    }

    fn run_loop(wheel: Arc<Self>) {
        loop {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Self::run_step(&wheel);
            }));
        }
    }

    fn run_step(wheel: &Arc<Self>) {
        let mut guard = wheel.lock.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(top) = guard.heap.peek() {
            if !guard.active_tokens.contains(&top.token) {
                guard.heap.pop();
            } else {
                break;
            }
        }
        let Some(top) = guard.heap.peek() else {
            guard = wheel.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            drop(guard);
            return;
        };
        let now = Instant::now();
        if top.deadline <= now {
            let expired = guard.heap.pop().expect("peeked watchdog entry");
            let still_active = guard.active_tokens.remove(&expired.token);
            drop(guard);
            if still_active {
                Self::fire_expired(expired);
            }
            return;
        }
        let wait = top.deadline.saturating_duration_since(now);
        let (next, _) = wheel
            .cvar
            .wait_timeout(guard, wait)
            .unwrap_or_else(|e| e.into_inner());
        drop(next);
    }

    fn fire_expired(expired: WatchdogEntry) {
        // Synchronize with `TimeoutWatchdog::stop()` via the per-entry gate so:
        // 1. If `stop()` won the race after `wheel.lock` release, we never touch `timed_out`,
        //    `cancel_flag`, or the shared `ExternalReaderRegistry` of a subsequent evaluation.
        // 2. If we win the race and external readers are registered, we offload blocking
        //    `cancel_all()` (which may `child.wait()`) onto a short-lived reaper thread so this
        //    process-wide wheel thread never stalls other evaluators' timeouts, while `stop()`
        //    waits on `gate` until `cancel_all()` finishes.
        let needs_external_cancel = {
            let mut st = expired.gate.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stopped {
                return;
            }
            st.firing = true;
            expired.timed_out.store(true, Ordering::SeqCst);
            expired.cancel_flag.cancel();
            if expired.external_readers.is_empty() {
                st.cancel_done = true;
                expired.gate.cvar.notify_all();
                false
            } else {
                true
            }
        };

        if !needs_external_cancel {
            return;
        }

        let readers_for_thread = Arc::clone(&expired.external_readers);
        let gate_for_thread = Arc::clone(&expired.gate);
        let spawn_res = thread::Builder::new()
            .name("pkl-timeout-reaper".into())
            .spawn(move || {
                let _done = CancelDoneGuard(gate_for_thread);
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    readers_for_thread.cancel_all();
                }));
            });
        if spawn_res.is_err() {
            let _done = CancelDoneGuard(expired.gate);
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                expired.external_readers.cancel_all();
            }));
        }
    }

    fn register(
        &self,
        deadline: Instant,
        timed_out: Arc<AtomicBool>,
        cancel_flag: Arc<CancelFlag>,
        external_readers: Arc<ExternalReaderRegistry>,
        gate: Arc<WatchdogGate>,
    ) -> u64 {
        let mut guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut token = guard.next_token;
        guard.next_token = guard.next_token.wrapping_add(1).max(1);
        while guard.active_tokens.contains(&token) {
            token = guard.next_token;
            guard.next_token = guard.next_token.wrapping_add(1).max(1);
        }
        let prev_earliest = guard.heap.peek().map(|e| e.deadline);
        guard.active_tokens.insert(token);
        guard.heap.push(WatchdogEntry {
            deadline,
            token,
            timed_out,
            cancel_flag,
            external_readers,
            gate,
        });
        if prev_earliest.is_none_or(|prev| deadline < prev) {
            self.cvar.notify_one();
        }
        token
    }

    fn cancel(&self, token: u64) {
        let mut guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.active_tokens.remove(&token);
        while let Some(top) = guard.heap.peek() {
            if !guard.active_tokens.contains(&top.token) {
                guard.heap.pop();
            } else {
                break;
            }
        }
        let compact_limit = guard.active_tokens.len().saturating_mul(2).max(64);
        if guard.heap.len() > compact_limit {
            let state = &mut *guard;
            state
                .heap
                .retain(|entry| state.active_tokens.contains(&entry.token));
        }
    }
}

/// Cancellable wall-clock watchdog backed by a lazy process-wide timer wheel.
/// Aborts blocking HTTP / external-reader I/O when `--timeout` elapses without
/// spawning or joining an OS thread per evaluation call.
struct ActiveWatchdog {
    wheel: Option<Arc<SharedTimerWheel>>,
    token: Option<u64>,
    timed_out: Arc<AtomicBool>,
    gate: Option<Arc<WatchdogGate>>,
}

struct TimeoutWatchdog {
    active: Option<ActiveWatchdog>,
}

impl TimeoutWatchdog {
    fn none() -> Self {
        Self { active: None }
    }

    fn start(
        timeout_ms: Option<u64>,
        cancel_flag: Arc<CancelFlag>,
        external_readers: Arc<ExternalReaderRegistry>,
    ) -> Self {
        Self::start_on(
            Arc::clone(SharedTimerWheel::global()),
            timeout_ms,
            cancel_flag,
            external_readers,
        )
    }

    fn start_on(
        wheel: Arc<SharedTimerWheel>,
        timeout_ms: Option<u64>,
        cancel_flag: Arc<CancelFlag>,
        external_readers: Arc<ExternalReaderRegistry>,
    ) -> Self {
        let Some(ms) = timeout_ms else {
            return Self { active: None };
        };
        let timed_out = Arc::new(AtomicBool::new(false));
        if ms == 0 {
            timed_out.store(true, Ordering::SeqCst);
            cancel_flag.cancel();
            external_readers.cancel_all();
            return Self {
                active: Some(ActiveWatchdog {
                    wheel: None,
                    token: None,
                    timed_out,
                    gate: None,
                }),
            };
        }
        let Some(deadline) = Instant::now().checked_add(Duration::from_millis(ms)) else {
            // Far-future timeout (> Instant max): can never expire during this evaluation.
            return Self {
                active: Some(ActiveWatchdog {
                    wheel: None,
                    token: None,
                    timed_out,
                    gate: None,
                }),
            };
        };
        let gate = Arc::new(WatchdogGate::new());
        let token = wheel.register(
            deadline,
            Arc::clone(&timed_out),
            cancel_flag,
            external_readers,
            Arc::clone(&gate),
        );
        Self {
            active: Some(ActiveWatchdog {
                wheel: Some(wheel),
                token: Some(token),
                timed_out,
                gate: Some(gate),
            }),
        }
    }

    fn triggered(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|w| w.timed_out.load(Ordering::SeqCst))
    }

    fn stop(mut self) -> bool {
        self.finish_inner();
        self.triggered()
    }

    fn finish_inner(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        if let (Some(wheel), Some(token)) = (active.wheel.take(), active.token.take()) {
            wheel.cancel(token);
        }
        if let Some(gate) = active.gate.take() {
            gate.stop_and_wait();
        }
    }
}

impl Drop for TimeoutWatchdog {
    fn drop(&mut self) {
        self.finish_inner();
    }
}

/// Complete native Host environment for `pkl-runtime` evaluation & import analysis.
pub struct NativeHost {
    fs: NativeFs,
    modulepath: NativeModulePathResolver,
    http: Arc<NativeHttpClient>,
    owns_http_client: bool,
    external_readers: Arc<ExternalReaderRegistry>,
    package_resolver: Arc<PackageResolver>,
    project_deps: Option<ProjectDependenciesManager>,
    cancel_flag: Arc<CancelFlag>,
    cpu_profiler: Option<Arc<crate::profiler::CpuProfiler>>,
    clock_epoch: Instant,
    properties: Vec<(String, String)>,
    environment: Vec<(String, String)>,
    timeout_ms: Option<u64>,
    test_mode: bool,
    trace_mode: TraceMode,
    power_assertions: bool,
    editor_url_scheme: String,
    internal_pkl_binary_eval: bool,
    use_color: bool,
    logger: Option<Arc<dyn HostLogger>>,
    frame_transformer: Option<Arc<dyn HostFrameTransformer>>,
    skip_default_frame_transform: bool,
    custom_security: Option<Arc<dyn CustomSecurityChecker>>,
    custom_module_readers: Vec<Arc<dyn CustomModuleReader>>,
    custom_resource_readers: Vec<Arc<dyn CustomResourceReader>>,
    /// Loaded module bytes staged between `Resolve`/`ResolveKey` and `LoadSource`.
    staged_sources: Mutex<BTreeMap<PklString, Vec<u8>>>,
    /// Canonical filesystem paths staged between `Resolve`/`ResolveKey` and `LoadSource`
    /// so `file:` modules are only opened and read on cache miss (`LoadSource`), matching
    /// upstream `ModuleKeys.File.resolve` vs `ResolvedModuleKeys.File.loadSource`.
    resolved_file_paths: Mutex<Vec<(PklString, PathBuf)>>,
    /// Loaded custom module sources staged between `Resolve`/`ResolveKey` and `LoadSource`.
    staged_custom_sources: Mutex<BTreeMap<PklString, ModuleSource>>,
}

/// Scoped timeout watchdog + thread-local cancellation guard for driving a
/// native `SourceSession` or `ReplSession` request with cooperative/blocking timeout.
pub struct EvalTimeoutGuard {
    watchdog: TimeoutWatchdog,
    _scoped_cancel: ScopedEvalCancel,
}

impl EvalTimeoutGuard {
    pub fn triggered(&self) -> bool {
        self.watchdog.triggered()
    }

    pub fn stop(self) -> bool {
        self.watchdog.stop()
    }
}

impl NativeHost {
    pub fn new(config: NativeHostConfig) -> Result<Self, String> {
        Self::with_extensions(config, NativeHostExtensions::default())
    }

    pub fn with_extensions(
        config: NativeHostConfig,
        ext: NativeHostExtensions,
    ) -> Result<Self, String> {
        let normalized_root = match &config.root_dir {
            Some(dir) => {
                let real = canonicalize_root_dir(dir).map_err(|err| {
                    format!("Failed to normalize rootDir `{}`: {err}", dir.display())
                })?;
                Some(real.to_string_lossy().into_owned())
            }
            None => None,
        };

        let mut ext_mod_schemes = config.external_module_schemes.clone();
        for scheme in config
            .external_module_readers
            .keys()
            .chain(ext.extra_allowed_module_schemes.iter())
        {
            if !ext_mod_schemes
                .iter()
                .any(|s| s.eq_ignore_ascii_case(scheme))
            {
                ext_mod_schemes.push(scheme.clone());
            }
        }
        let mut ext_res_schemes = config.external_resource_schemes.clone();
        for scheme in config
            .external_resource_readers
            .keys()
            .chain(ext.extra_allowed_resource_schemes.iter())
        {
            if !ext_res_schemes.iter().any(|s| s == scheme) {
                ext_res_schemes.push(scheme.clone());
            }
        }

        let enforce_nofollow = normalized_root.is_some();
        let policy = if ext.custom_security.is_some() {
            let allow_all = vec![".*".to_string()];
            SecurityPolicy::new(Some(&allow_all), Some(&allow_all), None)?
        } else {
            SecurityPolicy::new(
                config.allowed_modules.as_deref(),
                config.allowed_resources.as_deref(),
                normalized_root,
            )?
            .with_external_module_schemes(&ext_mod_schemes)?
            .with_external_resource_schemes(&ext_res_schemes)?
        };

        let mut http_cfg = config.http;
        if let Some(ms) = config.timeout_ms {
            http_cfg.connect_timeout_ms = http_cfg.connect_timeout_ms.min(ms);
            http_cfg.request_timeout_ms = http_cfg.request_timeout_ms.min(ms);
        }

        let cancel_flag = ext.cancel_flag.unwrap_or_default();
        let (http, owns_http_client) = match ext.http_client {
            Some(shared) => (shared, false),
            None => (
                Arc::new(NativeHttpClient::new(
                    http_cfg,
                    config.ca_certs,
                    cancel_flag.clone(),
                )),
                true,
            ),
        };

        let external_readers = if config.external_module_readers.is_empty()
            && config.external_resource_readers.is_empty()
        {
            static EMPTY_READERS: std::sync::OnceLock<Arc<ExternalReaderRegistry>> =
                std::sync::OnceLock::new();
            Arc::clone(EMPTY_READERS.get_or_init(|| Arc::new(ExternalReaderRegistry::new(0))))
        } else {
            let req_timeout = config.timeout_ms.map(Duration::from_millis);
            let mut registry = ExternalReaderRegistry::new(0);
            for (scheme, reader_cfg) in config.external_module_readers {
                registry.register_module_reader_with(scheme, reader_cfg, |cfg| {
                    Arc::new(NativeExternalReaderProcess::with_timeouts(
                        cfg.clone(),
                        DEFAULT_CLOSE_TIMEOUT,
                        req_timeout,
                    ))
                });
            }
            for (scheme, reader_cfg) in config.external_resource_readers {
                registry.register_resource_reader_with(scheme, reader_cfg, |cfg| {
                    Arc::new(NativeExternalReaderProcess::with_timeouts(
                        cfg.clone(),
                        DEFAULT_CLOSE_TIMEOUT,
                        req_timeout,
                    ))
                });
            }
            Arc::new(registry)
        };

        let pkg_transport: Arc<dyn PackageTransport> =
            Arc::new(NativePackageTransport::with_custom_security(
                http.clone(),
                Arc::new(policy.clone()),
                ext.custom_security.clone(),
            ));
        let package_resolver = Arc::new(match config.module_cache_dir {
            Some(cache_dir) => PackageResolver::disk_cached(
                pkg_transport,
                Arc::new(DiskPackageCache::new(cache_dir)),
                config.test_mode,
            ),
            None => PackageResolver::in_memory(pkg_transport, config.test_mode),
        });

        let mut properties = config.properties;
        if let Some(output_format) = ext.output_format {
            if let Some(entry) = properties.iter_mut().find(|(k, _)| k == "pkl.outputFormat") {
                entry.1 = output_format;
            } else {
                properties.push(("pkl.outputFormat".to_string(), output_format));
            }
        }

        Ok(Self {
            fs: NativeFs::new(policy).with_enforce_nofollow(enforce_nofollow),
            modulepath: NativeModulePathResolver::new(config.module_paths),
            http,
            owns_http_client,
            external_readers,
            package_resolver,
            project_deps: config.project_dependencies,
            cancel_flag,
            cpu_profiler: ext.cpu_profiler,
            clock_epoch: Instant::now(),
            properties,
            environment: config.environment,
            timeout_ms: config.timeout_ms,
            test_mode: config.test_mode,
            trace_mode: config.trace_mode,
            power_assertions: config.power_assertions,
            editor_url_scheme: config.editor_url_scheme,
            internal_pkl_binary_eval: config.internal_pkl_binary_eval,
            use_color: ext.use_color,
            logger: ext.logger,
            frame_transformer: ext.frame_transformer,
            skip_default_frame_transform: ext.skip_default_frame_transform,
            custom_security: ext.custom_security,
            custom_module_readers: ext.custom_module_readers,
            custom_resource_readers: ext.custom_resource_readers,
            staged_sources: Mutex::new(BTreeMap::new()),
            resolved_file_paths: Mutex::new(Vec::new()),
            staged_custom_sources: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn policy(&self) -> &SecurityPolicy {
        self.fs.policy()
    }

    pub fn fs(&self) -> &NativeFs {
        &self.fs
    }

    pub fn http_client(&self) -> Arc<NativeHttpClient> {
        self.http.clone()
    }

    pub fn package_resolver(&self) -> Arc<PackageResolver> {
        self.package_resolver.clone()
    }

    pub fn external_readers(&self) -> &ExternalReaderRegistry {
        &self.external_readers
    }

    pub fn external_readers_arc(&self) -> Arc<ExternalReaderRegistry> {
        self.external_readers.clone()
    }

    pub fn cancel_flag(&self) -> Arc<CancelFlag> {
        self.cancel_flag.clone()
    }

    pub fn clock_ms(&self) -> u64 {
        self.clock_epoch.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    pub fn use_color(&self) -> bool {
        self.use_color
    }

    pub fn timeout_ms(&self) -> Option<u64> {
        self.timeout_ms
    }

    pub fn project_dependencies(&self) -> Option<&ProjectDependenciesManager> {
        self.project_deps.as_ref()
    }

    pub fn cancel(&self) {
        self.cancel_flag.cancel();
        self.external_readers.cancel_all();
    }

    pub fn is_closed(&self) -> bool {
        if self.owns_http_client {
            self.http.is_closed() && self.modulepath.is_closed()
        } else {
            self.modulepath.is_closed() && self.cancel_flag.is_cancelled()
        }
    }

    /// Closes all owned native resources (HTTP client if owned, external & custom readers,
    /// package resolver, modulepath archive handles, staged buffers).
    pub fn close(&self) {
        self.cancel_flag.cancel();
        self.external_readers.close_all();
        for reader in &self.custom_module_readers {
            reader.close();
        }
        for reader in &self.custom_resource_readers {
            reader.close();
        }
        self.package_resolver.close();
        if self.owns_http_client {
            self.http.close();
        }
        self.modulepath.close();
        let mut staged = self
            .staged_sources
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        staged.clear();
        let mut resolved_paths = self
            .resolved_file_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        resolved_paths.clear();
        let mut custom_staged = self
            .staged_custom_sources
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        custom_staged.clear();
    }

    pub fn check_resolve_module(&self, uri: &PklString) -> Result<(), ModuleHostError> {
        if let Some(ref checker) = self.custom_security {
            checker
                .check_resolve_module(uri)
                .map_err(|msg| ModuleHostError::SecurityManagerException { message: Some(msg) })
        } else {
            self.fs.check_resolve_module(uri)
        }
    }

    fn check_import_module(
        &self,
        importer: &PklString,
        import_uri: &PklString,
    ) -> Result<(), ModuleHostError> {
        if let Some(ref checker) = self.custom_security {
            checker
                .check_import_module(importer, import_uri)
                .map_err(|msg| ModuleHostError::SecurityManagerException { message: Some(msg) })
        } else {
            self.fs.policy().check_import_module(importer, import_uri)
        }
    }

    fn check_read_resource(&self, uri: &PklString) -> Result<(), ReadFailure> {
        if let Some(ref checker) = self.custom_security {
            checker
                .check_read_resource(uri)
                .map_err(|msg| ReadFailure::SecurityManagerException { message: Some(msg) })
        } else {
            self.fs
                .check_uri(uri, true)
                .map_err(|msg| ReadFailure::SecurityManagerException { message: Some(msg) })
        }
    }

    fn check_resolve_resource_for_glob(&self, uri: &PklString) -> Result<(), ModuleHostError> {
        if let Some(ref checker) = self.custom_security {
            checker
                .check_resolve_resource(uri)
                .map_err(|msg| ModuleHostError::SecurityManagerException { message: Some(msg) })
        } else {
            self.fs
                .check_uri(uri, true)
                .map_err(|msg| ModuleHostError::SecurityManagerException { message: Some(msg) })
        }
    }

    fn emit_log_event(&self, event: &pkl_runtime::logging::LogEvent, stderr: &mut Vec<u8>) {
        if let Some(ref logger) = self.logger {
            logger.log(event.level, &event.message, &event.frame);
        } else {
            let level = match event.level {
                LogLevel::Trace => "TRACE",
                LogLevel::Warn => "WARN",
            };
            let uri = event.frame.module_uri.to_java_utf8();
            let message = event.message.to_java_utf8();
            let space = if message.ends_with('\n') { "" } else { " " };
            stderr.extend_from_slice(format!("pkl: {level}: {message}{space}({uri})\n").as_bytes());
        }
    }

    fn transform_log_frame(&self, frame: LogFrame) -> LogFrame {
        if self.skip_default_frame_transform {
            return match &self.frame_transformer {
                Some(custom) => custom.transform(frame),
                None => frame,
            };
        }
        let transformed = if self.test_mode {
            frame
        } else {
            let mut transformed = FrameTransformer::Default.transform(frame);
            let uri_str = transformed.module_uri.to_java_utf8();
            if uri_str.starts_with("file:") {
                let formatted = self
                    .editor_url_scheme
                    .replace("%{url}", &uri_str)
                    .replace("%{line}", &transformed.start_line.to_string());
                transformed.module_uri = PklString::from(formatted);
            } else if uri_str.len() >= 8
                && uri_str[..8].eq_ignore_ascii_case("package:")
                && let Ok(asset_uri) = PackageAssetUri::parse(transformed.module_uri.clone())
                && let Ok(meta) = self
                    .package_resolver
                    .get_dependency_metadata(&asset_uri.package, None)
                && let Some(ref scheme) = meta.source_code_url_scheme
            {
                // Mirrors `StackFrameTransformers.replacePackageUriWithSourceCodeUrl`
                // (`StackFrameTransformers.java:47-88`).
                let path = asset_uri.asset_path.to_java_utf8();
                let formatted = scheme
                    .to_java_utf8()
                    .replace("%{path}", &path)
                    .replace("%{url}", &uri_str)
                    .replace("%{line}", &transformed.start_line.to_string())
                    .replace("%{endLine}", &transformed.end_line.to_string())
                    .replace("%{column}", &transformed.start_column.to_string())
                    .replace("%{endColumn}", &transformed.end_column.to_string());
                transformed.module_uri = PklString::from(formatted);
            }
            transformed
        };
        match &self.frame_transformer {
            Some(custom) => custom.transform(transformed),
            None => transformed,
        }
    }

    fn format_timeout_output(&self, timeout_ms: u64) -> ModuleOutputResult {
        let message = format!("{}\n", format_timeout_message(timeout_ms));
        ModuleOutputResult {
            phase: FrontendPhase::ModuleOutput,
            disposition: None,
            reason: None,
            stdout: Vec::new(),
            stderr: message.into_bytes(),
            exit_code: 1,
        }
    }

    fn session_options(&self, diagnostic_profile: DiagnosticProfile) -> SourceSessionOptions {
        SourceSessionOptions {
            evaluation: pkl_runtime::evaluation::EvaluationOptions {
                power_assertions: self.power_assertions,
            },
            trace_mode: self.trace_mode,
            log_delivery: LogDelivery::Host,
            frame_transformer: if diagnostic_profile == DiagnosticProfile::CliBundledSettings
                || self.frame_transformer.is_some()
                || self.skip_default_frame_transform
                || self.test_mode
            {
                FrameTransformer::Host
            } else {
                FrameTransformer::Default
            },
            platform_data: true,
        }
    }

    /// Returns `true` when built-in standard module schemes (`file:///`, `pkl:`) are not
    /// overridden by custom security checks, external module readers, or custom module readers
    /// claiming built-in, malformed, non-hierarchical, or fragment-path schemes.
    pub(crate) fn can_use_pure_standard_host(&self) -> bool {
        if self.custom_security.is_some() {
            return false;
        }
        if !self.external_readers.module_schemes().is_empty() {
            return false;
        }
        const BUILTIN_SCHEMES: &[&str] = &[
            "file",
            "pkl",
            "repl",
            "http",
            "https",
            "modulepath",
            "package",
            "projectpackage",
            "jar",
        ];
        self.custom_module_readers.iter().all(|reader| {
            reader
                .exclusive_hierarchical_custom_scheme()
                .is_some_and(|scheme| {
                    if !is_valid_rfc3986_scheme(scheme)
                        || BUILTIN_SCHEMES
                            .iter()
                            .any(|builtin| scheme.eq_ignore_ascii_case(builtin))
                    {
                        return false;
                    }
                    let path_probe = PklString::from(format!("{scheme}:/probe.pkl"));
                    let fragment_probe =
                        PklString::from(format!("{scheme}://probe/probe.pkl#/probe.pkl"));
                    !reader.has_fragment_paths(&path_probe)
                        && !reader.has_fragment_paths(&fragment_probe)
                })
        })
    }

    /// Creates a reusable public `SourceSession` (shared module cache across calls)
    /// configured with this host's evaluation, tracing, color, and frame-transformer settings.
    pub fn new_public_session(&self, diagnostic_profile: DiagnosticProfile) -> SourceSession {
        let pure_standard = self.can_use_pure_standard_host();
        let mut session = SourceSession::module_evaluator(self.session_options(diagnostic_profile))
            .with_color(self.use_color)
            .with_pure_standard_host(pure_standard)
            .with_reusable_timeouts(true);
        session.set_platform_metadata(Some(crate::fs::detect_native_platform_metadata()));
        session
    }

    /// Normalizes a top-level [`ModuleSourceSpec`], expanding `@dep/...` URIs when
    /// project dependencies are configured and no inline contents are provided.
    pub fn resolve_module_source_spec(
        &self,
        spec: ModuleSourceSpec,
    ) -> Result<ModuleSourceSpec, ModuleHostError> {
        if spec.contents.is_none()
            && let Some(raw) = spec.uri.as_str()
            && raw.starts_with('@')
        {
            let resolved = self.resolve_top_level_dependency_uri(raw)?;
            return Ok(ModuleSourceSpec {
                uri: resolved,
                contents: None,
            });
        }
        Ok(spec)
    }

    /// Drives an already-started operation on a reusable `SourceSession` using this host's
    /// monotonic clock, custom/external/built-in handlers, and per-call timeout watchdog,
    /// without closing `session` or `self`.
    fn start_eval_watchdog(&self, timeout_ms: Option<u64>) -> (TimeoutWatchdog, ScopedEvalCancel) {
        if let Some(ms) = timeout_ms {
            let eval_cancel = CancelFlag::new();
            let deadline = Instant::now().checked_add(Duration::from_millis(ms));
            let guard = ScopedEvalCancel::push_pair(
                self.cancel_flag.clone(),
                Some(eval_cancel.clone()),
                deadline,
            );
            (
                TimeoutWatchdog::start(timeout_ms, eval_cancel, self.external_readers.clone()),
                guard,
            )
        } else {
            let guard = ScopedEvalCancel::push(self.cancel_flag.clone());
            (TimeoutWatchdog::none(), guard)
        }
    }

    #[inline]
    pub fn reset_cancel_flag_if_set(&self) {
        if self.cancel_flag.is_cancelled() {
            self.cancel_flag.reset();
        }
    }

    /// Starts a scoped timeout watchdog and thread-local cancellation guard for
    /// a single request (e.g. from `pkl-repl`).
    pub fn start_eval_timeout_guard(&self, timeout_ms: Option<u64>) -> EvalTimeoutGuard {
        let (watchdog, scoped_cancel) = self.start_eval_watchdog(timeout_ms);
        EvalTimeoutGuard {
            watchdog,
            _scoped_cancel: scoped_cancel,
        }
    }

    pub fn drive_public_session(
        &self,
        session: &mut SourceSession,
        stderr: &mut Vec<u8>,
    ) -> Result<Value, RuntimeError> {
        self.drive_public_session_with_timeout(session, self.timeout_ms, stderr)
    }

    pub fn drive_public_session_with_timeout(
        &self,
        session: &mut SourceSession,
        timeout_ms: Option<u64>,
        stderr: &mut Vec<u8>,
    ) -> Result<Value, RuntimeError> {
        self.drive_public_session_inner(session, timeout_ms, timeout_ms, false, stderr)
    }

    fn drive_public_session_inner(
        &self,
        session: &mut SourceSession,
        timeout_ms: Option<u64>,
        reported_timeout_ms: Option<u64>,
        allow_internal_synthetic_repl: bool,
        stderr: &mut Vec<u8>,
    ) -> Result<Value, RuntimeError> {
        let (watchdog, _scoped_cancel) = if timeout_ms.is_some() {
            let (wd, guard) = self.start_eval_watchdog(timeout_ms);
            (wd, Some(guard))
        } else {
            (TimeoutWatchdog::none(), None)
        };
        let frozen_clock = session.host_session().last_clock();
        let now_ms = || {
            if timeout_ms.is_some() {
                self.clock_ms()
            } else {
                frozen_clock
            }
        };
        let opts = DriveOptions {
            has_timeout: timeout_ms.is_some(),
            lazy_scoped_cancel: _scoped_cancel.is_none(),
            allow_internal_synthetic_repl,
            reported_timeout_ms,
        };
        let result = self.drive_source_session_inner(session, &now_ms, &watchdog, opts, stderr);
        let timed_out = watchdog.stop();
        let display_timeout = reported_timeout_ms.or(timeout_ms).unwrap_or(0);
        match result {
            Ok(value) => Ok(value),
            Err(err) if timed_out && err.kind != ErrorKind::Timeout => {
                if session.reusable_timeouts() {
                    session.abort_active_operation();
                }
                Err(RuntimeError::new(
                    ErrorKind::Timeout,
                    format_timeout_message(display_timeout),
                ))
            }
            Err(err) => Err(err),
        }
    }

    /// Evaluates an expression against `source` on a persistent `SourceSession` and returns
    /// `pkl-binary` MessagePack bytes (shared by `pkl-server`, `crates/pkl`, and `pkl-doc`).
    pub fn evaluate_expression_pkl_binary_on(
        &self,
        session: &mut SourceSession,
        source: ModuleSourceSpec,
        expression: &str,
    ) -> Result<Vec<u8>, String> {
        let mut ignored_stderr = Vec::new();
        self.evaluate_expression_pkl_binary_inner(
            session,
            source,
            expression,
            self.timeout_ms,
            self.timeout_ms,
            false,
            &mut ignored_stderr,
        )
    }

    /// Evaluates `expression` against `source` into `pkl-binary` bytes on an existing
    /// `SourceSession`, appending any formatted `trace()` / `warn()` log output into `logs`.
    pub fn evaluate_expression_pkl_binary_on_with_logs(
        &self,
        session: &mut SourceSession,
        source: ModuleSourceSpec,
        expression: &str,
        logs: &mut Vec<u8>,
    ) -> Result<Vec<u8>, String> {
        self.evaluate_expression_pkl_binary_inner(
            session,
            source,
            expression,
            self.timeout_ms,
            self.timeout_ms,
            false,
            logs,
        )
    }

    /// Evaluates an internal synthetic `repl:text` reflection module (used by `pkl run` command
    /// inspection) without requiring `repl:` in `--allowed-modules`, while still enforcing the
    /// user's `SecurityPolicy` on every imported module/resource (including user `import("repl:...")`)
    /// and honoring a caller-supplied remaining timeout budget.
    pub fn evaluate_internal_expression_pkl_binary_on(
        &self,
        session: &mut SourceSession,
        source: ModuleSourceSpec,
        expression: &str,
        timeout_ms: Option<u64>,
        reported_timeout_ms: Option<u64>,
    ) -> Result<Vec<u8>, String> {
        let mut ignored_stderr = Vec::new();
        self.evaluate_expression_pkl_binary_inner(
            session,
            source,
            expression,
            timeout_ms,
            reported_timeout_ms,
            true,
            &mut ignored_stderr,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_expression_pkl_binary_inner(
        &self,
        session: &mut SourceSession,
        source: ModuleSourceSpec,
        expression: &str,
        timeout_ms: Option<u64>,
        reported_timeout_ms: Option<u64>,
        allow_internal_synthetic_repl: bool,
        stderr: &mut Vec<u8>,
    ) -> Result<Vec<u8>, String> {
        let spec = match self.resolve_module_source_spec(source) {
            Ok(spec) => spec,
            Err(err) => {
                let res = self.render_primary_load_error("", err, &ModuleEvalOptions::default());
                return Err(String::from_utf8_lossy(&res.stderr)
                    .trim_end_matches('\n')
                    .to_string());
            }
        };
        let outcome = (|| -> Result<Vec<u8>, RuntimeError> {
            let now = if timeout_ms.is_some() {
                self.clock_ms()
            } else {
                session.host_session().last_clock()
            };
            session.start_evaluation_pkl_binary(spec, expression, now, timeout_ms)?;
            let val = self.drive_public_session_inner(
                session,
                timeout_ms,
                reported_timeout_ms,
                allow_internal_synthetic_repl,
                stderr,
            )?;
            SourceSession::result_bytes(val).map(|b| b.to_vec())
        })();
        let display_timeout = reported_timeout_ms
            .or(timeout_ms)
            .or(self.timeout_ms)
            .unwrap_or(0);
        match outcome {
            Ok(bytes) => Ok(bytes),
            Err(err) if err.kind == ErrorKind::Timeout => {
                Err(format_timeout_message(display_timeout))
            }
            Err(err) => Err(session.format_error(err)),
        }
    }

    /// Convenience one-shot wrapper around [`Self::evaluate_expression_pkl_binary_on`].
    pub fn evaluate_expression_pkl_binary(
        &self,
        source: ModuleSourceSpec,
        expression: &str,
    ) -> Result<Vec<u8>, String> {
        let mut session = self.new_public_session(DiagnosticProfile::ApiIdentity);
        let result = self.evaluate_expression_pkl_binary_on(&mut session, source, expression);
        session.close();
        result
    }

    /// Evaluates `output.text` on a persistent `SourceSession`.
    pub fn evaluate_output_text_on(
        &self,
        session: &mut SourceSession,
        source: ModuleSourceSpec,
    ) -> Result<String, String> {
        let spec = self.resolve_module_source_spec(source).map_err(|err| {
            let res = self.render_primary_load_error("", err, &ModuleEvalOptions::default());
            String::from_utf8_lossy(&res.stderr)
                .trim_end_matches('\n')
                .to_string()
        })?;
        let mut stderr = Vec::new();
        let outcome = (|| -> Result<String, RuntimeError> {
            let now = if self.timeout_ms.is_some() {
                self.clock_ms()
            } else {
                session.host_session().last_clock()
            };
            session.start_evaluation(spec, "output.text", now, self.timeout_ms)?;
            let val = self.drive_public_session(session, &mut stderr)?;
            SourceSession::result_string(val).map(|s| s.to_java_utf8())
        })();
        match outcome {
            Ok(text) => Ok(text),
            Err(err) if err.kind == ErrorKind::Timeout => {
                Err(format_timeout_message(self.timeout_ms.unwrap_or(0)))
            }
            Err(err) => Err(session.format_error(err)),
        }
    }

    /// Evaluates `output.bytes` on a persistent `SourceSession`.
    pub fn evaluate_output_bytes_on(
        &self,
        session: &mut SourceSession,
        source: ModuleSourceSpec,
    ) -> Result<Vec<u8>, String> {
        let spec = self.resolve_module_source_spec(source).map_err(|err| {
            let res = self.render_primary_load_error("", err, &ModuleEvalOptions::default());
            String::from_utf8_lossy(&res.stderr)
                .trim_end_matches('\n')
                .to_string()
        })?;
        let mut stderr = Vec::new();
        let outcome = (|| -> Result<Vec<u8>, RuntimeError> {
            let now = if self.timeout_ms.is_some() {
                self.clock_ms()
            } else {
                session.host_session().last_clock()
            };
            session.start_evaluation_output_bytes(spec, now, self.timeout_ms)?;
            let val = self.drive_public_session(session, &mut stderr)?;
            SourceSession::result_bytes(val).map(|b| b.to_vec())
        })();
        match outcome {
            Ok(bytes) => Ok(bytes),
            Err(err) if err.kind == ErrorKind::Timeout => {
                Err(format_timeout_message(self.timeout_ms.unwrap_or(0)))
            }
            Err(err) => Err(session.format_error(err)),
        }
    }

    /// Evaluates an expression as a string (`ToString`) on a persistent `SourceSession`.
    pub fn evaluate_expression_string_on(
        &self,
        session: &mut SourceSession,
        source: ModuleSourceSpec,
        expression: &str,
    ) -> Result<String, String> {
        let spec = self.resolve_module_source_spec(source).map_err(|err| {
            let res = self.render_primary_load_error("", err, &ModuleEvalOptions::default());
            String::from_utf8_lossy(&res.stderr)
                .trim_end_matches('\n')
                .to_string()
        })?;
        let mut stderr = Vec::new();
        let outcome = (|| -> Result<String, RuntimeError> {
            let now = if self.timeout_ms.is_some() {
                self.clock_ms()
            } else {
                session.host_session().last_clock()
            };
            session.start_evaluation(spec, expression, now, self.timeout_ms)?;
            let val = self.drive_public_session(session, &mut stderr)?;
            SourceSession::result_string(val).map(|s| s.to_java_utf8())
        })();
        match outcome {
            Ok(text) => Ok(text),
            Err(err) if err.kind == ErrorKind::Timeout => {
                Err(format_timeout_message(self.timeout_ms.unwrap_or(0)))
            }
            Err(err) => Err(session.format_error(err)),
        }
    }

    /// Loads and returns the raw module `Value` on a persistent `SourceSession`
    /// (shared by `pkl-doc` / schema extraction and `crates/pkl`).
    pub fn load_module_on(
        &self,
        session: &mut SourceSession,
        source: ModuleSourceSpec,
    ) -> Result<Value, String> {
        let mut stderr = Vec::new();
        self.load_module_on_with_stderr(session, source, &mut stderr)
    }

    pub fn load_module_on_with_stderr(
        &self,
        session: &mut SourceSession,
        source: ModuleSourceSpec,
        stderr: &mut Vec<u8>,
    ) -> Result<Value, String> {
        let spec = self.resolve_module_source_spec(source).map_err(|err| {
            let res = self.render_primary_load_error("", err, &ModuleEvalOptions::default());
            String::from_utf8_lossy(&res.stderr)
                .trim_end_matches('\n')
                .to_string()
        })?;
        let outcome = (|| -> Result<Value, RuntimeError> {
            let now = if self.timeout_ms.is_some() {
                self.clock_ms()
            } else {
                session.host_session().last_clock()
            };
            session.start_load_module(spec, now, self.timeout_ms)?;
            self.drive_public_session(session, stderr)
        })();
        match outcome {
            Ok(val) => Ok(val),
            Err(err) if err.kind == ErrorKind::Timeout => {
                Err(format_timeout_message(self.timeout_ms.unwrap_or(0)))
            }
            Err(err) => Err(session.format_error(err)),
        }
    }

    /// Evaluates a `HostSession` entry point using real monotonic wall-clock `Instant`,
    /// enforcing `timeout_ms` and `CancelFlag`, and unconditionally cleaning up resources
    /// and draining cancelled Host tokens before returning.
    pub fn run_session(
        &self,
        session: &mut HostSession,
        entry: usize,
        inputs: Vec<Value>,
        step_budget: usize,
    ) -> (Result<Value, RuntimeError>, CleanupReport) {
        let start = Instant::now();
        let frozen_clock = session.last_clock();
        let now_ms = || {
            if self.timeout_ms.is_some() {
                frozen_clock
                    .saturating_add(start.elapsed().as_millis().min(u64::MAX as u128) as u64)
            } else {
                frozen_clock
            }
        };
        let (watchdog, _scoped_cancel) = self.start_eval_watchdog(self.timeout_ms);

        let profiling = self.cpu_profiler.as_ref().is_some_and(|p| p.is_active());
        if profiling {
            session.set_profiling_enabled(true);
        }
        let step_budget = if profiling {
            step_budget.min(4096)
        } else {
            step_budget
        };
        let outcome = (|| -> Result<Value, RuntimeError> {
            session.start(entry, inputs, now_ms(), self.timeout_ms)?;
            loop {
                if self.cancel_flag.is_cancelled() && !watchdog.triggered() {
                    session.cancel();
                }
                match session.poll(now_ms(), step_budget) {
                    HostPoll::Ready(result) => return result,
                    HostPoll::Yielded => {
                        if let Some(ref profiler) = self.cpu_profiler
                            && profiler.is_active()
                        {
                            profiler.maybe_sample(|| session.sample_stack_frames());
                        }
                        continue;
                    }
                    HostPoll::Read { token, .. } => {
                        let req = session.read_request(&token)?;
                        let result = self.handle_read_request(&req);
                        let t = now_ms();
                        if self.cancel_flag.is_cancelled() && !watchdog.triggered() {
                            session.cancel();
                        }
                        session.complete_read(&token, result, t)?;
                    }
                    HostPoll::Module { token, request } => {
                        let completion = self.handle_module_request(&request);
                        let t = now_ms();
                        if self.cancel_flag.is_cancelled() && !watchdog.triggered() {
                            session.cancel();
                        }
                        session.complete_module(&token, completion, t)?;
                    }
                    HostPoll::Glob { token, request } => {
                        let completion = self.handle_glob_request(&request);
                        let t = now_ms();
                        if self.cancel_flag.is_cancelled() && !watchdog.triggered() {
                            session.cancel();
                        }
                        session.complete_glob(&token, completion, t)?;
                    }
                    HostPoll::Log { token, event } => {
                        if let Some(ref logger) = self.logger {
                            logger.log(event.level, &event.message, &event.frame);
                        }
                        session.acknowledge_log(&token, Ok(()), now_ms())?;
                    }
                    HostPoll::TransformFrame { token, frame } => {
                        let transformed = self.transform_log_frame((*frame).clone());
                        session.complete_frame_transform(&token, Ok(transformed), now_ms())?;
                    }
                }
            }
        })();

        let _ = watchdog.stop();
        self.external_readers.close_all();
        self.package_resolver.close();
        let report = CleanupReport {
            cancelled_reads: session.drain_cancelled_reads(),
            cancelled_modules: session.drain_cancelled_modules(),
            cancelled_globs: session.drain_cancelled_globs(),
            http_closed: {
                self.http.close();
                self.http.is_closed()
            },
            modulepath_closed: {
                self.modulepath.close();
                self.modulepath.is_closed()
            },
            external_readers_closed: true,
        };
        session.close();
        (outcome, report)
    }

    /// Evaluates a Pkl module to raw `ModuleOutputResult` (`stdout`/`stderr`/`exit_code`)
    /// using real monotonic `Instant` clock, enforcing `timeout_ms` and `CancelFlag`, and
    /// closing all native Host resources before returning (Wave 1 API preserved).
    pub fn evaluate_module_output(
        &self,
        input: ModuleSourceInput<'_>,
        options: &ModuleEvalOptions,
    ) -> (ModuleOutputResult, CleanupReport) {
        let sanitized = sanitized_eval_options(options);
        let (result, cancelled_reads, cancelled_modules, cancelled_globs) = self
            .run_compiled_module_output(
                LosslessModuleSourceInput::from(input),
                None,
                &sanitized,
                Instant::now(),
            );
        self.external_readers.close_all();
        self.package_resolver.close();
        let report = CleanupReport {
            cancelled_reads,
            cancelled_modules,
            cancelled_globs,
            http_closed: {
                self.http.close();
                self.http.is_closed()
            },
            modulepath_closed: {
                self.modulepath.close();
                self.modulepath.is_closed()
            },
            external_readers_closed: true,
        };
        (result, report)
    }

    /// Evaluates a top-level URI (or supplied stdin source) for CLI `eval` (single module
    /// or `-x`/`--expression`) WITHOUT closing the host so multi-module commands share
    /// caches and external reader processes until `self.close()`.
    pub fn eval_uri_output(
        &self,
        uri: &str,
        supplied_text: Option<&str>,
        expression: Option<&str>,
        options: &ModuleEvalOptions,
    ) -> ModuleOutputResult {
        let start = Instant::now();
        let sanitized = sanitized_eval_options(options);

        let primary = match supplied_text {
            Some(text) => PrimaryModuleSource {
                original_uri: PklString::from(uri),
                resolved_uri: PklString::from(uri),
                text: SourceText::from(text),
                inferred_name: infer_name_for_uri(uri),
            },
            None => match self.load_primary_module_with_timeout(uri, start, &sanitized) {
                Ok(src) => src,
                Err(failure) => return failure,
            },
        };

        let input = LosslessModuleSourceInput {
            text: primary.text,
            uri: primary.original_uri,
            inferred_name: primary.inferred_name,
        };
        let (result, _, _, _) =
            self.run_compiled_module_output(input, expression, &sanitized, start);
        result
    }

    /// Evaluates a top-level URI for CLI `eval -m` (`output.files` streaming), invoking
    /// `consumer(path_spec, eval_bytes)` lazily per entry without closing the host.
    pub fn eval_uri_output_files<E, F>(
        &self,
        uri: &str,
        supplied_text: Option<&str>,
        options: &ModuleEvalOptions,
        mut consumer: F,
    ) -> NativeStreamingOutputFilesOutcome<E>
    where
        F: FnMut(&PklString, &mut dyn FnMut() -> Result<Vec<u8>, ()>) -> Result<(), E>,
    {
        let start = Instant::now();
        let sanitized = sanitized_eval_options(options);

        let primary = match supplied_text {
            Some(text) => PrimaryModuleSource {
                original_uri: PklString::from(uri),
                resolved_uri: PklString::from(uri),
                text: SourceText::from(text),
                inferred_name: infer_name_for_uri(uri),
            },
            None => match self.load_primary_module_with_timeout(uri, start, &sanitized) {
                Ok(src) => src,
                Err(failure) => return NativeStreamingOutputFilesOutcome::EvalFailure(failure),
            },
        };

        let input = LosslessModuleSourceInput {
            text: primary.text,
            uri: primary.original_uri,
            inferred_name: primary.inferred_name,
        };

        let pure_standard = self.can_use_pure_standard_host();
        let mut session = match SourceSession::compile_output_colored(
            input,
            &[],
            &sanitized,
            self.session_options(sanitized.diagnostic_profile),
            self.use_color,
        ) {
            Ok(mut s) => {
                s.set_platform_metadata(Some(crate::fs::detect_native_platform_metadata()));
                s.with_pure_standard_host(pure_standard)
            }
            Err(error) => return NativeStreamingOutputFilesOutcome::EvalFailure(error.into()),
        };

        let remaining_ms = self.remaining_timeout_ms(start);
        if let Some(limit) = self.timeout_ms
            && remaining_ms == Some(0)
        {
            session.close();
            return NativeStreamingOutputFilesOutcome::EvalFailure(
                self.format_timeout_output(limit),
            );
        }

        let (watchdog, _scoped_cancel) = self.start_eval_watchdog(remaining_ms);
        let mut stderr = Vec::new();
        let now_ms = || {
            if self.timeout_ms.is_some() {
                start.elapsed().as_millis().min(u64::MAX as u128) as u64
            } else {
                0
            }
        };

        let keys_result = (|| -> Result<Vec<PklString>, RuntimeError> {
            let now = now_ms();
            let rem = self.timeout_ms.map(|limit| limit.saturating_sub(now));
            if watchdog.triggered() || (self.timeout_ms.is_some() && rem == Some(0) && now > 0) {
                return Err(RuntimeError::new(
                    ErrorKind::Timeout,
                    format_timeout_message(self.timeout_ms.unwrap_or(0)),
                ));
            }
            session.start_output_file_keys(now, rem)?;
            let val = self.drive_source_session(
                &mut session,
                &now_ms,
                &watchdog,
                self.timeout_ms.is_some(),
                false,
                &mut stderr,
            )?;
            SourceSession::result_output_file_keys(val)
        })();

        let keys = match keys_result {
            Ok(keys) => keys,
            Err(err) => {
                let timed_out = watchdog.stop();
                let mut res = if timed_out || err.kind == ErrorKind::Timeout {
                    self.format_timeout_output(self.timeout_ms.unwrap_or(0))
                } else {
                    session.output_failure(err).into()
                };
                stderr.extend_from_slice(&res.stderr);
                res.stderr = stderr;
                session.close();
                return NativeStreamingOutputFilesOutcome::EvalFailure(res);
            }
        };

        let mut eval_failure: Option<RuntimeError> = None;
        let mut consumer_error: Option<E> = None;

        for key in &keys {
            let mut eval_bytes = || -> Result<Vec<u8>, ()> {
                match (|| -> Result<Vec<u8>, RuntimeError> {
                    let now = now_ms();
                    let rem = self.timeout_ms.map(|limit| limit.saturating_sub(now));
                    if watchdog.triggered()
                        || (self.timeout_ms.is_some() && rem == Some(0) && now > 0)
                    {
                        return Err(RuntimeError::new(
                            ErrorKind::Timeout,
                            format_timeout_message(self.timeout_ms.unwrap_or(0)),
                        ));
                    }
                    session.start_output_file_bytes(key.clone(), now, rem)?;
                    let val = self.drive_source_session(
                        &mut session,
                        &now_ms,
                        &watchdog,
                        self.timeout_ms.is_some(),
                        false,
                        &mut stderr,
                    )?;
                    SourceSession::result_bytes(val).map(|b| b.to_vec())
                })() {
                    Ok(bytes) => Ok(bytes),
                    Err(err) => {
                        eval_failure = Some(err);
                        Err(())
                    }
                }
            };
            if let Err(err) = consumer(key, &mut eval_bytes) {
                consumer_error = Some(err);
                break;
            }
        }

        let timed_out = watchdog.stop();
        if let Some(err) = eval_failure {
            let mut res = if timed_out || err.kind == ErrorKind::Timeout {
                self.format_timeout_output(self.timeout_ms.unwrap_or(0))
            } else {
                session.output_failure(err).into()
            };
            stderr.extend_from_slice(&res.stderr);
            res.stderr = stderr;
            session.close();
            return NativeStreamingOutputFilesOutcome::EvalFailure(res);
        }
        session.close();
        if let Some(error) = consumer_error {
            return NativeStreamingOutputFilesOutcome::ConsumerError { error, stderr };
        }
        NativeStreamingOutputFilesOutcome::Ok { stderr }
    }

    /// Evaluates one or more Pkl expressions against a loaded module using the full
    /// `NativeHost` (used by `PklProject`, `settings.pkl`, and `pkl:test` runners).
    /// Returns `(values, captured_logs)`.
    pub fn evaluate_expressions(
        &self,
        uri: &str,
        text: &str,
        inferred_name: &str,
        expressions: &[String],
    ) -> Result<(Vec<Value>, String), String> {
        let start = Instant::now();
        let now_ms = || {
            if self.timeout_ms.is_some() {
                start.elapsed().as_millis().min(u64::MAX as u128) as u64
            } else {
                0
            }
        };
        let (watchdog, _scoped_cancel) = self.start_eval_watchdog(self.timeout_ms);

        let mut session = SourceSession::compile_expressions_text(
            SourceText::from(text),
            PklString::from(uri),
            PklString::from(inferred_name),
            expressions,
            self.session_options(DiagnosticProfile::CliBundledSettings),
        )
        .map_err(|e| e.to_java_utf8())?
        .with_color(self.use_color)
        .with_pure_standard_host(self.can_use_pure_standard_host());
        session.set_platform_metadata(Some(crate::fs::detect_native_platform_metadata()));

        let mut logs = Vec::new();
        let mut values = Vec::with_capacity(expressions.len());
        for idx in 0..expressions.len() {
            let now = now_ms();
            let rem = self.timeout_ms.map(|limit| limit.saturating_sub(now));
            if watchdog.triggered() || (self.timeout_ms.is_some() && rem == Some(0) && now > 0) {
                let _ = watchdog.stop();
                session.close();
                return Err(format_timeout_message(self.timeout_ms.unwrap_or(0)));
            }
            if let Err(err) = session.start_path(idx, now, rem) {
                let timed_out = watchdog.stop();
                let msg = if timed_out || err.kind == ErrorKind::Timeout {
                    format_timeout_message(self.timeout_ms.unwrap_or(0))
                } else {
                    session.format_error(err)
                };
                session.close();
                return Err(msg);
            }
            match self.drive_source_session(
                &mut session,
                &now_ms,
                &watchdog,
                self.timeout_ms.is_some(),
                false,
                &mut logs,
            ) {
                Ok(val) => values.push(val),
                Err(err) => {
                    let timed_out = watchdog.stop();
                    let msg = if timed_out || err.kind == ErrorKind::Timeout {
                        format_timeout_message(self.timeout_ms.unwrap_or(0))
                    } else {
                        session.format_error(err)
                    };
                    session.close();
                    return Err(msg);
                }
            }
        }
        let _ = watchdog.stop();
        session.close();
        let log_str = String::from_utf8_lossy(&logs).into_owned();
        Ok((values, log_str))
    }

    /// Evaluates one or more Pkl expressions against a single compiled `SourceSession`,
    /// isolating per-expression runtime errors instead of aborting subsequent paths.
    /// Compilation/syntax errors or timeouts abort and return `Err(message)`.
    /// Returns `(per_expression_results, captured_logs)`.
    pub fn evaluate_expressions_partial(
        &self,
        uri: &str,
        text: &str,
        inferred_name: &str,
        expressions: &[String],
    ) -> Result<(Vec<Result<Value, String>>, String), String> {
        let start = Instant::now();
        let now_ms = || {
            if self.timeout_ms.is_some() {
                start.elapsed().as_millis().min(u64::MAX as u128) as u64
            } else {
                0
            }
        };
        let (watchdog, _scoped_cancel) = self.start_eval_watchdog(self.timeout_ms);

        let mut session = SourceSession::compile_expressions_text(
            SourceText::from(text),
            PklString::from(uri),
            PklString::from(inferred_name),
            expressions,
            self.session_options(DiagnosticProfile::CliBundledSettings),
        )
        .map_err(|e| e.to_java_utf8())?
        .with_color(self.use_color)
        .with_pure_standard_host(self.can_use_pure_standard_host());
        session.set_platform_metadata(Some(crate::fs::detect_native_platform_metadata()));

        let mut logs = Vec::new();
        let mut results = Vec::with_capacity(expressions.len());
        for idx in 0..expressions.len() {
            let now = now_ms();
            let rem = self.timeout_ms.map(|limit| limit.saturating_sub(now));
            if watchdog.triggered() || (self.timeout_ms.is_some() && rem == Some(0) && now > 0) {
                let _ = watchdog.stop();
                session.close();
                return Err(format_timeout_message(self.timeout_ms.unwrap_or(0)));
            }
            if let Err(err) = session.start_path(idx, now, rem) {
                if watchdog.triggered() {
                    let _ = watchdog.stop();
                    session.close();
                    return Err(format_timeout_message(self.timeout_ms.unwrap_or(0)));
                }
                results.push(Err(session.format_error(err)));
                continue;
            }
            match self.drive_source_session(
                &mut session,
                &now_ms,
                &watchdog,
                self.timeout_ms.is_some(),
                false,
                &mut logs,
            ) {
                Ok(val) => results.push(Ok(val)),
                Err(err) => {
                    if watchdog.triggered() || err.kind == pkl_runtime::value::ErrorKind::Timeout {
                        let _ = watchdog.stop();
                        session.close();
                        return Err(format_timeout_message(self.timeout_ms.unwrap_or(0)));
                    }
                    results.push(Err(session.format_error(err)));
                }
            }
        }
        let _ = watchdog.stop();
        session.close();
        let log_str = String::from_utf8_lossy(&logs).into_owned();
        Ok((results, log_str))
    }

    fn remaining_timeout_ms(&self, start: Instant) -> Option<u64> {
        self.timeout_ms.map(|limit| {
            let elapsed = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
            limit.saturating_sub(elapsed)
        })
    }

    fn load_primary_module_with_timeout(
        &self,
        raw_uri: &str,
        start: Instant,
        options: &ModuleEvalOptions,
    ) -> Result<PrimaryModuleSource, ModuleOutputResult> {
        let (watchdog, _scoped_cancel) = self.start_eval_watchdog(self.remaining_timeout_ms(start));

        let resolved_uri_pkl = if raw_uri.starts_with('@') {
            match self.resolve_top_level_dependency_uri(raw_uri) {
                Ok(u) => u,
                Err(host_err) => {
                    let timed_out = watchdog.stop();
                    if timed_out {
                        return Err(self.format_timeout_output(self.timeout_ms.unwrap_or(0)));
                    }
                    return Err(self.render_primary_load_error(raw_uri, host_err, options));
                }
            }
        } else {
            PklString::from(raw_uri)
        };

        let load_res = self.resolve_primary_module(&resolved_uri_pkl);
        let timed_out = watchdog.stop();
        if timed_out {
            return Err(self.format_timeout_output(self.timeout_ms.unwrap_or(0)));
        }
        match load_res {
            Ok(primary) => Ok(primary),
            Err(host_err) => Err(self.render_primary_load_error(
                &resolved_uri_pkl.to_java_utf8(),
                host_err,
                options,
            )),
        }
    }

    /// Resolves and loads a primary module URI via `SelectKey -> ResolveKey -> LoadSource`.
    pub fn resolve_primary_module(
        &self,
        uri: &PklString,
    ) -> Result<PrimaryModuleSource, ModuleHostError> {
        let key_id = ModuleKeyId(1);
        let select_req = ModuleRequest {
            id: 1,
            kind: ModuleRequestKind::SelectKey {
                id: key_id,
                uri: uri.clone(),
                phase: pkl_runtime::modules::SelectionPhase::Primary,
            },
        };
        let key = match self.handle_module_request(&select_req) {
            ModuleCompletion::KeySelected(Ok(k)) => k,
            ModuleCompletion::KeySelected(Err(err)) => return Err(err),
            _ => return Err(ModuleHostError::NoLoader),
        };

        let resolved_key_id = pkl_runtime::modules::ResolvedKeyId(1);
        let resolve_req = ModuleRequest {
            id: 2,
            kind: ModuleRequestKind::ResolveKey {
                key: key.clone(),
                resolved_key_id,
                phase: pkl_runtime::modules::ResolutionPhase::Primary,
            },
        };
        let (resolved_key, resolved) = match self.handle_module_request(&resolve_req) {
            ModuleCompletion::KeyResolved(Ok(rk)) => {
                let m = rk.module.clone();
                (rk, m)
            }
            ModuleCompletion::Resolved(Ok(r)) => {
                let rk = ResolvedModuleKey {
                    id: resolved_key_id,
                    key: key.clone(),
                    handle: key.handle.clone(),
                    module: r.clone(),
                };
                (rk, r)
            }
            ModuleCompletion::Resolved(Err(err)) | ModuleCompletion::KeyResolved(Err(err)) => {
                return Err(err);
            }
            _ => return Err(ModuleHostError::NoLoader),
        };

        let load_req = ModuleRequest {
            id: 3,
            kind: ModuleRequestKind::LoadSource {
                key: resolved_key,
                resolved: resolved.clone(),
            },
        };
        let source = match self.handle_module_request(&load_req) {
            ModuleCompletion::Source(Ok(s)) => s,
            ModuleCompletion::Source(Err(err)) => return Err(err),
            _ => return Err(ModuleHostError::NotFound),
        };

        let inferred_name = if source.inferred_name.is_empty() {
            infer_name_for_uri(&resolved.original_uri.to_java_utf8())
        } else {
            source.inferred_name
        };

        Ok(PrimaryModuleSource {
            original_uri: resolved.original_uri,
            resolved_uri: resolved.resolved_uri,
            text: source.text,
            inferred_name,
        })
    }

    /// Replays a primary-module `ModuleHostError` through `SourceSession::module_evaluator`
    /// with ZERO additional I/O so `pkl-runtime` renders the 100%-exact Java 0.32.0 error format.
    fn render_primary_load_error(
        &self,
        uri: &str,
        host_err: ModuleHostError,
        options: &ModuleEvalOptions,
    ) -> ModuleOutputResult {
        let mut session =
            SourceSession::module_evaluator(self.session_options(options.diagnostic_profile))
                .with_color(self.use_color);
        session.set_platform_metadata(Some(crate::fs::detect_native_platform_metadata()));
        let spec = ModuleSourceSpec {
            uri: PklString::from(uri),
            contents: None,
        };
        if let Err(err) = session.start_evaluation(spec, "output.text", 0, None) {
            let res: ModuleOutputResult = session.output_failure(err).into();
            session.close();
            return res;
        }
        let mut injected = Some(host_err);
        let result = loop {
            match session.poll(0, 1024) {
                HostPoll::Ready(res) => break res,
                HostPoll::Yielded => {}
                HostPoll::Module { token, request } => {
                    let completion = match &request.kind {
                        ModuleRequestKind::SelectKey { id, uri, .. } => {
                            if matches!(
                                injected,
                                Some(
                                    ModuleHostError::NoLoader
                                        | ModuleHostError::UriSyntax { .. }
                                        | ModuleHostError::ExternalReaderProcess { .. }
                                )
                            ) {
                                ModuleCompletion::KeySelected(Err(injected
                                    .take()
                                    .unwrap_or(ModuleHostError::NoLoader)))
                            } else {
                                ModuleCompletion::KeySelected(Ok(ModuleKey {
                                    id: *id,
                                    uri: uri.clone(),
                                    kind: ModuleKeyKind::Host,
                                    handle: "primary-error-replay".into(),
                                }))
                            }
                        }
                        ModuleRequestKind::QueryCachePolicy { .. } => {
                            ModuleCompletion::CachePolicy(Ok(true))
                        }
                        ModuleRequestKind::Resolve { .. } => {
                            ModuleCompletion::Resolved(Err(injected
                                .take()
                                .unwrap_or(ModuleHostError::NoLoader)))
                        }
                        ModuleRequestKind::ResolveKey { .. } => {
                            ModuleCompletion::KeyResolved(Err(injected
                                .take()
                                .unwrap_or(ModuleHostError::NoLoader)))
                        }
                        ModuleRequestKind::LoadSource { .. } => {
                            ModuleCompletion::Source(Err(injected
                                .take()
                                .unwrap_or(ModuleHostError::NotFound)))
                        }
                        _ => ModuleCompletion::Resolved(Err(injected
                            .take()
                            .unwrap_or(ModuleHostError::NoLoader))),
                    };
                    if let Err(err) = session.complete_module(&token, completion, 0) {
                        break Err(err);
                    }
                }
                HostPoll::TransformFrame { token, frame } => {
                    let transformed = self.transform_log_frame((*frame).clone());
                    if let Err(err) = session.complete_frame_transform(&token, Ok(transformed), 0) {
                        break Err(err);
                    }
                }
                HostPoll::Log { token, .. } => {
                    if let Err(err) = session.acknowledge_log(&token, Ok(()), 0) {
                        break Err(err);
                    }
                }
                _ => break Err(RuntimeError::new(ErrorKind::Type, "unexpected host poll")),
            }
        };
        let output: ModuleOutputResult = match result {
            Ok(_) => ModuleOutputResult {
                phase: FrontendPhase::ModuleOutput,
                disposition: None,
                reason: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
                exit_code: 0,
            },
            Err(err) => session.output_failure(err).into(),
        };
        session.close();
        output
    }

    fn run_compiled_module_output(
        &self,
        input: LosslessModuleSourceInput,
        expression: Option<&str>,
        options: &ModuleEvalOptions,
        start: Instant,
    ) -> (ModuleOutputResult, Vec<String>, Vec<String>, Vec<String>) {
        let session_opts = self.session_options(options.diagnostic_profile);
        let mut session = match expression {
            Some(expr) => match SourceSession::compile_output_expression_text_colored(
                input,
                expr,
                options,
                session_opts,
                self.use_color,
            ) {
                Ok(s) => s,
                Err(error) => {
                    let res: pkl_runtime::evaluation::frontend::ModuleFrontendResult = error.into();
                    return (res.into(), Vec::new(), Vec::new(), Vec::new());
                }
            },
            None => match SourceSession::compile_output_colored(
                input,
                &[],
                options,
                session_opts,
                self.use_color,
            ) {
                Ok(s) => s,
                Err(error) => return (error.into(), Vec::new(), Vec::new(), Vec::new()),
            },
        };
        session.set_pure_standard_host(self.can_use_pure_standard_host());
        session.set_platform_metadata(Some(crate::fs::detect_native_platform_metadata()));

        let remaining_ms = self.remaining_timeout_ms(start);
        if let Some(limit) = self.timeout_ms
            && remaining_ms == Some(0)
        {
            session.close();
            return (
                self.format_timeout_output(limit),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            );
        }

        let (watchdog, _scoped_cancel) = self.start_eval_watchdog(remaining_ms);
        let now_ms = || {
            if self.timeout_ms.is_some() {
                start.elapsed().as_millis().min(u64::MAX as u128) as u64
            } else {
                0
            }
        };
        let mut stderr = Vec::new();

        let run = (|| -> Result<Vec<u8>, RuntimeError> {
            let now = now_ms();
            let rem = self.timeout_ms.map(|limit| limit.saturating_sub(now));
            if watchdog.triggered() || (self.timeout_ms.is_some() && rem == Some(0) && now > 0) {
                return Err(RuntimeError::new(
                    ErrorKind::Timeout,
                    format_timeout_message(self.timeout_ms.unwrap_or(0)),
                ));
            }
            if expression.is_some() {
                session.start_path(0, now, rem)?;
                let val = self.drive_source_session(
                    &mut session,
                    &now_ms,
                    &watchdog,
                    self.timeout_ms.is_some(),
                    false,
                    &mut stderr,
                )?;
                SourceSession::result_string(val).map(|s| s.to_java_utf8().into_bytes())
            } else {
                session.start_output_bytes(now, rem)?;
                let val = self.drive_source_session(
                    &mut session,
                    &now_ms,
                    &watchdog,
                    self.timeout_ms.is_some(),
                    false,
                    &mut stderr,
                )?;
                SourceSession::result_bytes(val).map(|b| b.to_vec())
            }
        })();

        let timed_out = watchdog.stop();
        let mut result: ModuleOutputResult = match run {
            Ok(bytes) => ModuleOutputResult {
                phase: FrontendPhase::ModuleOutput,
                disposition: None,
                reason: None,
                stdout: bytes,
                stderr: Vec::new(),
                exit_code: 0,
            },
            Err(error) => {
                if timed_out || error.kind == ErrorKind::Timeout {
                    self.format_timeout_output(self.timeout_ms.unwrap_or(0))
                } else if expression.is_some() {
                    session.output_expression_failure(error).into()
                } else {
                    session.output_failure(error).into()
                }
            }
        };
        stderr.extend_from_slice(&result.stderr);
        result.stderr = stderr;

        let cancelled_reads = session.drain_cancelled_reads();
        let cancelled_modules = session.drain_cancelled_modules();
        let cancelled_globs = session.drain_cancelled_globs();
        session.close();
        (result, cancelled_reads, cancelled_modules, cancelled_globs)
    }

    fn drive_source_session(
        &self,
        session: &mut SourceSession,
        now_ms: &dyn Fn() -> u64,
        watchdog: &TimeoutWatchdog,
        has_timeout: bool,
        lazy_scoped_cancel: bool,
        stderr: &mut Vec<u8>,
    ) -> Result<Value, RuntimeError> {
        self.drive_source_session_inner(
            session,
            now_ms,
            watchdog,
            DriveOptions {
                has_timeout,
                lazy_scoped_cancel,
                allow_internal_synthetic_repl: false,
                reported_timeout_ms: self.timeout_ms,
            },
            stderr,
        )
    }

    fn drive_source_session_inner(
        &self,
        session: &mut SourceSession,
        now_ms: &dyn Fn() -> u64,
        watchdog: &TimeoutWatchdog,
        opts: DriveOptions,
        stderr: &mut Vec<u8>,
    ) -> Result<Value, RuntimeError> {
        let has_timeout = opts.has_timeout;
        let lazy_scoped_cancel = opts.lazy_scoped_cancel;
        let profiling = self.cpu_profiler.as_ref().is_some_and(|p| p.is_active());
        if profiling {
            session.set_profiling_enabled(true);
        }
        let step_budget = if has_timeout || profiling {
            4096
        } else {
            1_048_576
        };
        let base_clock = session.host_session().last_clock();
        let current_ms = || if has_timeout { now_ms() } else { base_clock };
        let mut _lazy_cancel: Option<ScopedEvalCancel> = None;
        let display_timeout = opts.reported_timeout_ms.or(self.timeout_ms).unwrap_or(0);
        let check_abort = |session: &mut SourceSession| -> Option<RuntimeError> {
            if watchdog.triggered() {
                if session.reusable_timeouts() {
                    session.abort_active_operation();
                } else {
                    session.cancel();
                }
                return Some(RuntimeError::new(
                    ErrorKind::Timeout,
                    format_timeout_message(display_timeout),
                ));
            }
            if self.cancel_flag.is_cancelled() {
                if session.reusable_timeouts() {
                    session.abort_active_operation();
                    return Some(RuntimeError::new(
                        ErrorKind::Cancelled,
                        "evaluation cancelled",
                    ));
                }
                session.cancel();
            }
            None
        };
        loop {
            if let Some(err) = check_abort(session) {
                return Err(err);
            }
            match session.poll(current_ms(), step_budget) {
                HostPoll::Ready(result) => return result,
                HostPoll::Yielded => {
                    if let Some(ref profiler) = self.cpu_profiler
                        && profiler.is_active()
                    {
                        profiler.maybe_sample(|| session.sample_stack_frames());
                    }
                }
                HostPoll::Read { token, .. } => {
                    if lazy_scoped_cancel && _lazy_cancel.is_none() {
                        _lazy_cancel = Some(ScopedEvalCancel::push(self.cancel_flag.clone()));
                    }
                    let req = session.read_request(&token)?;
                    let result = self.handle_read_request(&req);
                    let t = current_ms();
                    if let Some(err) = check_abort(session) {
                        return Err(err);
                    }
                    session.complete_read(&token, result, t)?;
                }
                HostPoll::Module { token, request } => {
                    if lazy_scoped_cancel && _lazy_cancel.is_none() {
                        _lazy_cancel = Some(ScopedEvalCancel::push(self.cancel_flag.clone()));
                    }
                    let completion = self
                        .handle_module_request_inner(&request, opts.allow_internal_synthetic_repl);
                    let t = current_ms();
                    if let Some(err) = check_abort(session) {
                        return Err(err);
                    }
                    session.complete_module(&token, completion, t)?;
                }
                HostPoll::Glob { token, request } => {
                    if lazy_scoped_cancel && _lazy_cancel.is_none() {
                        _lazy_cancel = Some(ScopedEvalCancel::push(self.cancel_flag.clone()));
                    }
                    let completion = self.handle_glob_request(&request);
                    let t = current_ms();
                    if let Some(err) = check_abort(session) {
                        return Err(err);
                    }
                    session.complete_glob(&token, completion, t)?;
                }
                HostPoll::TransformFrame { token, frame } => {
                    if lazy_scoped_cancel && _lazy_cancel.is_none() {
                        _lazy_cancel = Some(ScopedEvalCancel::push(self.cancel_flag.clone()));
                    }
                    let transformed = self.transform_log_frame((*frame).clone());
                    let t = current_ms();
                    if let Some(err) = check_abort(session) {
                        return Err(err);
                    }
                    session.complete_frame_transform(&token, Ok(transformed), t)?;
                }
                HostPoll::Log { token, event } => {
                    self.emit_log_event(&event, stderr);
                    session.acknowledge_log(&token, Ok(()), current_ms())?;
                }
            }
        }
    }

    /// Standalone native `Analyzer.importGraph` API backed by `ImportGraphAnalysis` + `NativeHost`.
    pub fn analyze_import_graph(
        &self,
        root_uris: impl IntoIterator<Item = PklString>,
    ) -> Result<ImportGraph, Box<AnalysisFailure>> {
        let (watchdog, _scoped_cancel) = self.start_eval_watchdog(self.timeout_ms);
        let mut analysis = ImportGraphAnalysis::new(root_uris);
        let result = loop {
            if watchdog.triggered() {
                break Err(Box::new(AnalysisFailure {
                    phase: "timeout",
                    module_uri: PklString::default(),
                    site: None,
                    cause: pkl_runtime::modules::analyze::FailureCause::Unsupported(
                        format_timeout_message(self.timeout_ms.unwrap_or(0)).into(),
                    ),
                    traversal_order_qualified: true,
                }));
            }
            if self.cancel_flag.is_cancelled() {
                break Err(Box::new(AnalysisFailure {
                    phase: "cancelled",
                    module_uri: PklString::default(),
                    site: None,
                    cause: pkl_runtime::modules::analyze::FailureCause::Unsupported(
                        "Evaluation was cancelled.".into(),
                    ),
                    traversal_order_qualified: true,
                }));
            }
            if let Some(glob_info) = analysis.take_pending_glob() {
                let mut check_abort = || -> Result<(), Box<AnalysisFailure>> {
                    if watchdog.triggered() {
                        return Err(Box::new(AnalysisFailure {
                            phase: "timeout",
                            module_uri: PklString::default(),
                            site: None,
                            cause: pkl_runtime::modules::analyze::FailureCause::Unsupported(
                                format_timeout_message(self.timeout_ms.unwrap_or(0)).into(),
                            ),
                            traversal_order_qualified: true,
                        }));
                    }
                    if self.cancel_flag.is_cancelled() {
                        return Err(Box::new(AnalysisFailure {
                            phase: "cancelled",
                            module_uri: PklString::default(),
                            site: None,
                            cause: pkl_runtime::modules::analyze::FailureCause::Unsupported(
                                "Evaluation was cancelled.".into(),
                            ),
                            traversal_order_qualified: true,
                        }));
                    }
                    Ok(())
                };
                match crate::analyze_glob::resolve_analysis_glob(self, &glob_info, &mut check_abort)
                {
                    Ok(Ok(matched_uris)) => {
                        analysis.complete_glob(matched_uris);
                        continue;
                    }
                    Ok(Err(cause)) => {
                        analysis.fail_glob(cause);
                        continue;
                    }
                    Err(abort_err) => break Err(abort_err),
                }
            }
            match analysis.poll() {
                AnalysisPoll::Ready(res) => break res,
                AnalysisPoll::Closed => {
                    break Err(Box::new(AnalysisFailure {
                        phase: "closed",
                        module_uri: PklString::default(),
                        site: None,
                        cause: pkl_runtime::modules::analyze::FailureCause::Unsupported(
                            "Analysis closed unexpectedly.".into(),
                        ),
                        traversal_order_qualified: true,
                    }));
                }
                AnalysisPoll::Request(request) => {
                    let completion = self.handle_module_request(&request);
                    if watchdog.triggered() {
                        break Err(Box::new(AnalysisFailure {
                            phase: "timeout",
                            module_uri: PklString::default(),
                            site: None,
                            cause: pkl_runtime::modules::analyze::FailureCause::Unsupported(
                                format_timeout_message(self.timeout_ms.unwrap_or(0)).into(),
                            ),
                            traversal_order_qualified: true,
                        }));
                    }
                    if self.cancel_flag.is_cancelled() {
                        break Err(Box::new(AnalysisFailure {
                            phase: "cancelled",
                            module_uri: PklString::default(),
                            site: None,
                            cause: pkl_runtime::modules::analyze::FailureCause::Unsupported(
                                "Evaluation was cancelled.".into(),
                            ),
                            traversal_order_qualified: true,
                        }));
                    }
                    if let Err(msg) = analysis.complete(request.id, completion) {
                        break Err(Box::new(AnalysisFailure {
                            phase: "host",
                            module_uri: PklString::default(),
                            site: None,
                            cause: pkl_runtime::modules::analyze::FailureCause::Unsupported(
                                msg.into(),
                            ),
                            traversal_order_qualified: true,
                        }));
                    }
                }
            }
        };
        let _ = watchdog.stop();
        analysis.close();
        result
    }

    // =========================================================================
    // Session-Owned Package & Project Dependency Resolution (Zero thread_local!)
    // =========================================================================

    fn resolve_top_level_dependency_uri(
        &self,
        authored: &str,
    ) -> Result<PklString, ModuleHostError> {
        let Some(ref mgr) = self.project_deps else {
            return Err(ModuleHostError::SecurityManagerException {
                message: Some(
                    "Cannot resolve dependency because there is no project found.\n\nIf you meant to import a path that starts with `@`, prefix the path with `./` (e.g. `import \"./@myPath\").\nIf you meant to import a dependency, ensure that this file is within a directory that contains a PklProject module."
                        .into(),
                ),
            });
        };
        let stripped = authored.strip_prefix('@').unwrap_or(authored);
        let (dep_name, asset_path) = match stripped.find('/') {
            Some(idx) => (&stripped[..idx], &stripped[idx..]),
            None => (stripped, "/"),
        };
        let deps = mgr.get_dependencies()?;
        let Some(entry) = deps.get(dep_name) else {
            return Err(ModuleHostError::SecurityManagerException {
                message: Some(
                    format!(
                        "Cannot find a dependency named `{dep_name}`, because it is not declared in the current project.\n\nTo fix this, add it to the `dependencies` section of your `PklProject` file, and resolve your dependencies."
                    )
                    .into(),
                ),
            });
        };
        let base = entry
            .package_uri()
            .to_project_package_uri()
            .without_checksums();
        let encoded = percent_encode_fragment(asset_path);
        Ok(format!("{}#{encoded}", base.uri).into())
    }

    fn resolve_package_or_dep_import_uri(
        &self,
        base_uri: &PklString,
        base_is_hierarchical: bool,
        authored_uri: &PklString,
    ) -> Result<PklString, ModuleHostError> {
        let base_str = base_uri.as_str().unwrap_or("");
        let authored_str = authored_uri.as_str().unwrap_or("");

        // 1. `@dep/...` dependency notation
        if let Some(stripped) = authored_str.strip_prefix('@') {
            let (dep_name, asset_path) = match stripped.find('/') {
                Some(idx) => (&stripped[..idx], &stripped[idx..]),
                None => (stripped, "/"),
            };

            // 1a. Importer is a `package:` or `projectpackage:` module
            if base_str.starts_with("package:") || base_str.starts_with("projectpackage:") {
                let asset_uri =
                    PackageAssetUri::parse(base_uri.clone()).map_err(map_package_uri_error)?;
                let encoded_asset = percent_encode_fragment(asset_path);

                if base_str.starts_with("projectpackage:")
                    && let Some(ref mgr) = self.project_deps
                {
                    // Local project dependency inside `PklProject.deps.json`
                    if let Some(local_deps) = mgr.get_local_package_dependencies(&asset_uri.package)
                    {
                        if let Some(dep_entry) = local_deps.get(dep_name) {
                            let target = dep_entry
                                .package_uri()
                                .to_project_package_uri()
                                .without_checksums();
                            return Ok(format!("{}#{encoded_asset}", target.uri).into());
                        }
                        let clean_pkg = asset_uri.package.display_name();
                        return Err(ModuleHostError::SecurityManagerException {
                            message: Some(
                                format!(
                                    "Cannot find dependency named `{dep_name}`, because it was not declared in package `{clean_pkg}`."
                                )
                                .into(),
                            ),
                        });
                    }

                    // Remote project dependency -> fetch metadata with lockfile checksum & remap via ProjectDependenciesManager
                    let resolved_dep = mgr.get_resolved_dependency(&asset_uri.package)?;
                    let expected_sha = match resolved_dep {
                        ProjectDepEntry::Remote { sha256, .. } => Some(sha256),
                        ProjectDepEntry::Local { .. } => None,
                    };
                    let meta = self
                        .package_resolver
                        .get_dependency_metadata(&asset_uri.package, expected_sha)?;
                    let mapped = mgr.resolve_package_dependencies(&asset_uri.package, &meta)?;
                    if let Some(dep_entry) = mapped.get(dep_name) {
                        let target = dep_entry
                            .package_uri()
                            .to_project_package_uri()
                            .without_checksums();
                        return Ok(format!("{}#{encoded_asset}", target.uri).into());
                    }
                    let clean_pkg = asset_uri.package.display_name();
                    return Err(ModuleHostError::SecurityManagerException {
                        message: Some(
                            format!(
                                "Cannot find dependency named `{dep_name}`, because it was not declared in package `{clean_pkg}`."
                            )
                            .into(),
                        ),
                    });
                }

                // External `package:` (or `projectpackage:` without project): metadata-only resolution
                let meta = self
                    .package_resolver
                    .get_dependency_metadata(&asset_uri.package, None)?;
                for dep in &meta.dependencies {
                    if dep.name == dep_name {
                        let target_uri = dep.package_uri.uri.as_str().unwrap_or("");
                        return Ok(format!("{target_uri}#{encoded_asset}").into());
                    }
                }
                let clean_pkg = asset_uri.package.display_name();
                return Err(ModuleHostError::SecurityManagerException {
                    message: Some(
                        format!(
                            "Cannot find dependency named `{dep_name}`, because it was not declared in package `{clean_pkg}`."
                        )
                        .into(),
                    ),
                });
            }

            // 1b. Importer is a local project file (or non-hierarchical module)
            if !base_is_hierarchical {
                return Err(ModuleHostError::SecurityManagerException {
                    message: Some(
                        format!(
                            "Cannot resolve dependency because project URI `{base_str}` does not have a hierarchical path."
                        )
                        .into(),
                    ),
                });
            }
            let Some(ref mgr) = self.project_deps else {
                return Err(ModuleHostError::SecurityManagerException {
                    message: Some(
                        "Cannot resolve dependency because there is no project found.\n\nIf you meant to import a path that starts with `@`, prefix the path with `./` (e.g. `import \"./@myPath\").\nIf you meant to import a dependency, ensure that this file is within a directory that contains a PklProject module."
                            .into(),
                    ),
                });
            };
            // Project directories loaded via `Project::load_from_path` are canonicalized
            // (`std::fs::canonicalize`, expanding Windows 8.3 short paths such as `RUNNER~1`
            // and macOS `/var` -> `/private/var`), whereas `analyzeImportGraph` preserves the
            // caller's authored `file:` root URI. Canonicalize `base_uri` when needed so
            // equivalent filesystem aliases within the project still match `mgr.has_uri(...)`
            // without admitting files outside the project tree.
            let canonical_base = if !mgr.has_uri(base_str) && base_str.starts_with("file:") {
                crate::fs::file_uri_to_path(base_uri).ok().and_then(|path| {
                    std::fs::canonicalize(&path)
                        .ok()
                        .or_else(|| {
                            let parent = path.parent()?;
                            let name = path.file_name()?;
                            Some(std::fs::canonicalize(parent).ok()?.join(name))
                        })
                        .map(|canon| crate::fs::path_to_file_uri(&canon).to_java_utf8())
                })
            } else {
                None
            };
            let effective_base = canonical_base.as_deref().unwrap_or(base_str);
            let (entry, resolved_asset) = mgr.resolve_dependency_notation(
                effective_base,
                base_is_hierarchical,
                authored_str,
            )?;
            let target = entry
                .package_uri()
                .to_project_package_uri()
                .without_checksums();
            let encoded = percent_encode_fragment(&resolved_asset);
            return Ok(format!("{}#{encoded}", target.uri).into());
        }

        // 2. Relative fragment path inside `package:` or `projectpackage:`
        if (base_str.starts_with("package:") || base_str.starts_with("projectpackage:"))
            && !has_uri_scheme(authored_str)
        {
            return pkl_runtime::host::resolve_module_key_uri(authored_uri, base_uri)
                .map(|resolved| {
                    pkl_runtime::host::security::normalize_security_uri(&resolved, true)
                })
                .map_err(|err| ModuleHostError::Unsupported(err.message));
        }

        pkl_runtime::host::resolve_module_key_uri(authored_uri, base_uri)
            .map_err(|err| ModuleHostError::Unsupported(err.message))
    }

    fn resolve_projectpackage_entry(
        &self,
        asset_uri: &PackageAssetUri,
    ) -> Result<ProjectDepEntry, ModuleHostError> {
        let Some(ref mgr) = self.project_deps else {
            return Err(ModuleHostError::SecurityManagerException {
                message: Some(
                    format!(
                        "Did not find a resolved dependency for package `{}`.\n\nRun `pkl project resolve` to update resolved dependencies.",
                        asset_uri.package.uri
                    )
                    .into(),
                ),
            });
        };
        mgr.get_resolved_dependency(&asset_uri.package).cloned()
    }

    fn check_local_project_file_uri(
        &self,
        file_uri: &PklString,
        check: LocalProjectAssetCheck,
    ) -> Result<(), ModuleHostError> {
        match check {
            LocalProjectAssetCheck::Module => self.check_resolve_module(file_uri),
            LocalProjectAssetCheck::ResourceRead => {
                self.check_read_resource(file_uri).map_err(|err| match err {
                    ReadFailure::SecurityManagerException { message } => {
                        ModuleHostError::SecurityManagerException { message }
                    }
                    ReadFailure::Io(io) => ModuleHostError::Io(io),
                    ReadFailure::UriSyntax { reason } => ModuleHostError::UriSyntax { reason },
                    ReadFailure::HttpClientException { message } => {
                        ModuleHostError::HttpClientException { message }
                    }
                    ReadFailure::ExternalReaderProcess { message } => {
                        ModuleHostError::ExternalReaderProcess { message }
                    }
                    ReadFailure::EvalError { message, hint } => {
                        ModuleHostError::EvalError { message, hint }
                    }
                })
            }
            LocalProjectAssetCheck::ResourceGlob => self.check_resolve_resource_for_glob(file_uri),
        }
    }

    fn resolve_confined_local_project_asset(
        &self,
        mgr: &ProjectDependenciesManager,
        local_rel_path: &str,
        asset_path: &str,
        uri: &PklString,
        check: LocalProjectAssetCheck,
    ) -> Result<PathBuf, ModuleHostError> {
        let is_resource = !matches!(check, LocalProjectAssetCheck::Module);
        let sub = pkl_runtime::packages::resolver::validate_local_subpath(asset_path)?;
        let dep_root = mgr.resolve_local_root_path(local_rel_path);
        let canonical_root = crate::fs::try_resolve_canonical_or_ancestor(&dep_root).map_err(|()| {
            ModuleHostError::SecurityManagerException {
                message: Some(
                    format!(
                        "Refusing to access local project package asset `{uri}`: unable to resolve package root safely."
                    )
                    .into(),
                ),
            }
        })?;
        let candidate = dep_root.join(&sub);
        let resolved = crate::fs::try_resolve_canonical_or_ancestor(&candidate).map_err(|()| {
            ModuleHostError::SecurityManagerException {
                message: Some(
                    format!(
                        "Refusing to access local project package asset `{uri}`: unable to resolve asset path safely."
                    )
                    .into(),
                ),
            }
        })?;
        if !pkl_runtime::host::security::is_path_under_root(
            &resolved.to_string_lossy(),
            &canonical_root.to_string_lossy(),
        ) {
            return Err(ModuleHostError::SecurityManagerException {
                message: Some(
                    format!(
                        "Refusing to access local project package asset `{uri}` outside package root `{}`.",
                        canonical_root.display()
                    )
                    .into(),
                ),
            });
        }
        // Mirror Apple Pkl 0.32.0 `ModuleKeys.ProjectPackage` / `ResourceReaders.ProjectPackageResource`:
        // local project dependencies delegate to `file:` and must pass full security policy
        // (`allowedModules`/`allowedResources`, `rootDir`, and `CustomSecurityChecker`).
        let resolved_uri = path_to_file_uri(&resolved);
        if candidate.is_absolute() {
            let candidate_uri = path_to_file_uri(&candidate);
            self.check_local_project_file_uri(&candidate_uri, check)?;
            if resolved_uri != candidate_uri {
                self.check_local_project_file_uri(&resolved_uri, check)?;
            }
        } else {
            self.check_local_project_file_uri(&resolved_uri, check)?;
        }
        if let Err(msg) = self.fs.policy().check_real_path_under_root_dir(
            uri,
            &resolved.to_string_lossy(),
            is_resource,
        ) {
            return Err(ModuleHostError::SecurityManagerException { message: Some(msg) });
        }
        Ok(resolved)
    }

    fn resolve_package_module_key(
        &self,
        uri: &PklString,
    ) -> Result<ResolvedModule, ModuleHostError> {
        self.check_resolve_module(uri)?;
        let asset_uri = PackageAssetUri::parse(uri.clone()).map_err(map_package_uri_error)?;

        if has_scheme_ignore_ascii_case(uri, "projectpackage:") {
            let entry = self.resolve_projectpackage_entry(&asset_uri)?;
            match entry {
                ProjectDepEntry::Local { path, .. } => {
                    let mgr = self.project_deps.as_ref().expect("project_deps checked");
                    let file_path = self.resolve_confined_local_project_asset(
                        mgr,
                        &path,
                        &asset_uri.asset_path.to_java_utf8(),
                        uri,
                        LocalProjectAssetCheck::Module,
                    )?;
                    let bytes = read_local_module_bytes(&file_path)?;
                    // Mirror Java `ModuleKeys.ProjectPackage.resolve` (`ModuleKeys.java:738-740`)
                    // delegating to `ModuleKeys.File.resolve` (`ModuleKeys.java:357`):
                    // `realPath.toUri()` produces canonical `file:///abs/path`.
                    let resolved_uri = PklString::from(file_uri_from_path(&file_path)?);
                    self.stage_source(&resolved_uri, bytes.clone());
                    self.stage_source(uri, bytes);
                    return Ok(ResolvedModule {
                        original_uri: uri.clone(),
                        resolved_uri,
                        source_uri: uri.clone(),
                    });
                }
                ProjectDepEntry::Remote { sha256, .. } => {
                    let bytes =
                        self.package_resolver
                            .get_bytes(&asset_uri, false, Some(&sha256))?;
                    self.stage_source(uri, bytes);
                    return Ok(ResolvedModule {
                        original_uri: uri.clone(),
                        resolved_uri: uri.clone(),
                        source_uri: uri.clone(),
                    });
                }
            }
        }

        let bytes = self.package_resolver.get_bytes(&asset_uri, false, None)?;
        self.stage_source(uri, bytes);
        Ok(ResolvedModule {
            original_uri: uri.clone(),
            resolved_uri: uri.clone(),
            source_uri: uri.clone(),
        })
    }

    fn read_package_resource(&self, resolved_uri: &PklString) -> Result<ReadResult, ReadFailure> {
        self.check_read_resource(resolved_uri)?;

        let asset_uri = PackageAssetUri::parse(resolved_uri.clone())
            .map_err(|err| module_err_to_read_failure(map_package_uri_error(err)))?;

        let expected_sha = if has_scheme_ignore_ascii_case(resolved_uri, "projectpackage:") {
            let entry = self
                .resolve_projectpackage_entry(&asset_uri)
                .map_err(module_err_to_read_failure)?;
            match entry {
                ProjectDepEntry::Local { path, .. } => {
                    let mgr = self.project_deps.as_ref().expect("project_deps checked");
                    let file_path = self
                        .resolve_confined_local_project_asset(
                            mgr,
                            &path,
                            &asset_uri.asset_path.to_java_utf8(),
                            resolved_uri,
                            LocalProjectAssetCheck::ResourceRead,
                        )
                        .map_err(module_err_to_read_failure)?;
                    return read_local_project_resource(&file_path, resolved_uri);
                }
                ProjectDepEntry::Remote { sha256, .. } => Some(sha256),
            }
        } else {
            None
        };

        match self
            .package_resolver
            .get_bytes(&asset_uri, true, expected_sha.as_ref())
        {
            Ok(bytes) => Ok(ReadResult::Resource(Resource {
                uri: resolved_uri.clone(),
                bytes: bytes.into(),
            })),
            Err(ModuleHostError::NotFound) => Ok(ReadResult::Missing),
            Err(ModuleHostError::Io(ref io))
                if io.message.as_ref().and_then(PklString::as_str) == Some("Is a directory") =>
            {
                let mut elements = self
                    .package_resolver
                    .list_elements(&asset_uri, expected_sha.as_ref())
                    .map_err(module_err_to_read_failure)?;
                elements.sort_by_key(|a| a.name.to_java_utf8());
                let mut listing = String::new();
                for elem in elements {
                    listing.push_str(&elem.name.to_java_utf8());
                    listing.push('\n');
                }
                Ok(ReadResult::Resource(Resource {
                    uri: resolved_uri.clone(),
                    bytes: listing.into_bytes().into(),
                }))
            }
            Err(err) => Err(module_err_to_read_failure(err)),
        }
    }

    fn package_has_element(
        &self,
        uri: &PklString,
        is_resource: bool,
    ) -> Result<bool, ModuleHostError> {
        if is_resource {
            self.check_resolve_resource_for_glob(uri)?;
        } else {
            self.check_resolve_module(uri)?;
        }
        let asset_uri = PackageAssetUri::parse(uri.clone()).map_err(map_package_uri_error)?;
        let expected_sha = if has_scheme_ignore_ascii_case(uri, "projectpackage:") {
            match self.resolve_projectpackage_entry(&asset_uri)? {
                ProjectDepEntry::Local { path, .. } => {
                    let mgr = self.project_deps.as_ref().expect("project_deps checked");
                    let check = if is_resource {
                        LocalProjectAssetCheck::ResourceGlob
                    } else {
                        LocalProjectAssetCheck::Module
                    };
                    let file_path = self.resolve_confined_local_project_asset(
                        mgr,
                        &path,
                        &asset_uri.asset_path.to_java_utf8(),
                        uri,
                        check,
                    )?;
                    return Ok(file_path.exists());
                }
                ProjectDepEntry::Remote { sha256, .. } => Some(sha256),
            }
        } else {
            None
        };
        self.package_resolver
            .has_element(&asset_uri, expected_sha.as_ref())
    }

    fn package_list_elements(
        &self,
        uri: &PklString,
        is_resource: bool,
    ) -> Result<Vec<PathElement>, ModuleHostError> {
        if is_resource {
            self.check_resolve_resource_for_glob(uri)?;
        } else {
            self.check_resolve_module(uri)?;
        }
        let asset_uri = PackageAssetUri::parse(uri.clone()).map_err(map_package_uri_error)?;
        let expected_sha = if has_scheme_ignore_ascii_case(uri, "projectpackage:") {
            match self.resolve_projectpackage_entry(&asset_uri)? {
                ProjectDepEntry::Local { path, .. } => {
                    let mgr = self.project_deps.as_ref().expect("project_deps checked");
                    let check = if is_resource {
                        LocalProjectAssetCheck::ResourceGlob
                    } else {
                        LocalProjectAssetCheck::Module
                    };
                    let dir_path = self.resolve_confined_local_project_asset(
                        mgr,
                        &path,
                        &asset_uri.asset_path.to_java_utf8(),
                        uri,
                        check,
                    )?;
                    return list_local_dir_elements(&dir_path);
                }
                ProjectDepEntry::Remote { sha256, .. } => Some(sha256),
            }
        } else {
            None
        };
        self.package_resolver
            .list_elements(&asset_uri, expected_sha.as_ref())
    }

    fn custom_module_reader_by_handle(
        &self,
        handle: &PklString,
    ) -> Option<&Arc<dyn CustomModuleReader>> {
        let idx = handle
            .as_str()
            .and_then(|s| s.strip_prefix("custom:module:"))
            .and_then(|n| n.parse::<usize>().ok())?;
        self.custom_module_readers.get(idx)
    }

    fn find_custom_module_reader_by_uri(
        &self,
        uri: &PklString,
    ) -> Option<(usize, &Arc<dyn CustomModuleReader>)> {
        self.custom_module_readers
            .iter()
            .enumerate()
            .find(|(_, reader)| reader.matches_uri(uri))
    }

    fn find_custom_resource_reader(
        &self,
        scheme: &str,
    ) -> Option<(usize, &Arc<dyn CustomResourceReader>)> {
        self.custom_resource_readers
            .iter()
            .enumerate()
            .rev()
            .find(|(_, reader)| reader.scheme().eq_ignore_ascii_case(scheme))
    }

    fn custom_resource_reader_by_handle(
        &self,
        handle: &PklString,
    ) -> Option<&Arc<dyn CustomResourceReader>> {
        let idx = handle
            .as_str()
            .and_then(|s| s.strip_prefix("custom:resource:"))
            .and_then(|n| n.parse::<usize>().ok())?;
        self.custom_resource_readers.get(idx)
    }

    fn stage_custom_source(&self, resolved: &ResolvedModule, source: ModuleSource) {
        let mut staged = self
            .staged_custom_sources
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        staged.insert(resolved.resolved_uri.clone(), source.clone());
        if resolved.original_uri != resolved.resolved_uri {
            staged.insert(resolved.original_uri.clone(), source);
        }
    }

    fn try_handle_custom_module_request(
        &self,
        request: &ModuleRequest,
    ) -> Option<ModuleCompletion> {
        if self.custom_module_readers.is_empty() {
            return None;
        }
        match &request.kind {
            ModuleRequestKind::SelectKey { id, uri, .. } => {
                let (idx, _) = self.find_custom_module_reader_by_uri(uri)?;
                Some(ModuleCompletion::KeySelected(Ok(ModuleKey {
                    id: *id,
                    uri: uri.clone(),
                    kind: ModuleKeyKind::Host,
                    handle: format!("custom:module:{idx}").into(),
                })))
            }
            ModuleRequestKind::Capabilities { key, module } => {
                let reader = key
                    .as_ref()
                    .and_then(|k| self.custom_module_reader_by_handle(&k.handle))
                    .or_else(|| {
                        let uri = key.as_ref().map(|k| &k.uri).unwrap_or(&module.original_uri);
                        self.find_custom_module_reader_by_uri(uri).map(|(_, r)| r)
                    })?;
                let uri = key.as_ref().map(|k| &k.uri).unwrap_or(&module.original_uri);
                Some(ModuleCompletion::Capabilities(Ok(ModuleCapabilities {
                    local: reader.is_local(uri),
                    hierarchical: reader.is_hierarchical(uri),
                    fragment_paths: reader.has_fragment_paths(uri),
                })))
            }
            ModuleRequestKind::QueryCachePolicy { key } => {
                let reader = self
                    .custom_module_reader_by_handle(&key.handle)
                    .or_else(|| {
                        self.find_custom_module_reader_by_uri(&key.uri)
                            .map(|(_, r)| r)
                    })?;
                Some(ModuleCompletion::CachePolicy(
                    Ok(reader.is_cached(&key.uri)),
                ))
            }
            ModuleRequestKind::QueryFragmentPaths { key } => {
                let reader = self
                    .custom_module_reader_by_handle(&key.handle)
                    .or_else(|| {
                        self.find_custom_module_reader_by_uri(&key.uri)
                            .map(|(_, r)| r)
                    })?;
                Some(ModuleCompletion::FragmentPaths(Ok(
                    reader.has_fragment_paths(&key.uri)
                )))
            }
            ModuleRequestKind::Resolve { key, .. } => {
                let reader = self.custom_module_reader_by_handle(&key.handle)?;
                if let Err(err) = self.check_resolve_module(&key.uri) {
                    return Some(ModuleCompletion::Resolved(Err(err)));
                }
                match reader.resolve_module(&key.uri) {
                    Ok((resolved, source)) => {
                        self.stage_custom_source(&resolved, source);
                        Some(ModuleCompletion::Resolved(Ok(resolved)))
                    }
                    Err(err) => Some(ModuleCompletion::Resolved(Err(err))),
                }
            }
            ModuleRequestKind::ResolveKey {
                key,
                resolved_key_id,
                ..
            } => {
                let reader = self.custom_module_reader_by_handle(&key.handle)?;
                if let Err(err) = self.check_resolve_module(&key.uri) {
                    return Some(ModuleCompletion::KeyResolved(Err(err)));
                }
                match reader.resolve_module(&key.uri) {
                    Ok((resolved, source)) => {
                        self.stage_custom_source(&resolved, source);
                        Some(ModuleCompletion::KeyResolved(Ok(ResolvedModuleKey {
                            id: *resolved_key_id,
                            key: key.clone(),
                            handle: key.handle.clone(),
                            module: resolved,
                        })))
                    }
                    Err(err) => Some(ModuleCompletion::KeyResolved(Err(err))),
                }
            }
            ModuleRequestKind::LoadSource { key, resolved } => {
                if self.custom_module_reader_by_handle(&key.handle).is_none()
                    && self
                        .custom_module_reader_by_handle(&key.key.handle)
                        .is_none()
                {
                    return None;
                }
                let mut staged = self
                    .staged_custom_sources
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let from_resolved = staged.remove(&resolved.resolved_uri);
                let from_original = if resolved.original_uri != resolved.resolved_uri {
                    staged.remove(&resolved.original_uri)
                } else {
                    None
                };
                if let Some(src) = from_resolved.or(from_original) {
                    return Some(ModuleCompletion::Source(Ok(src)));
                }
                drop(staged);
                let reader = self
                    .custom_module_reader_by_handle(&key.handle)
                    .or_else(|| self.custom_module_reader_by_handle(&key.key.handle))?;
                match reader.resolve_module(&resolved.original_uri) {
                    Ok((_, src)) => Some(ModuleCompletion::Source(Ok(src))),
                    Err(err) => Some(ModuleCompletion::Source(Err(err))),
                }
            }
            ModuleRequestKind::HasElement {
                key,
                module,
                element_uri,
            } => {
                let reader = key
                    .as_ref()
                    .and_then(|k| self.custom_module_reader_by_handle(&k.handle))
                    .or_else(|| {
                        self.find_custom_module_reader_by_uri(element_uri)
                            .or_else(|| self.find_custom_module_reader_by_uri(&module.original_uri))
                            .map(|(_, r)| r)
                    })?;
                if let Err(err) = self.check_resolve_module(element_uri) {
                    return Some(ModuleCompletion::HasElement(Err(err)));
                }
                Some(ModuleCompletion::HasElement(
                    reader.has_element(element_uri),
                ))
            }
            ModuleRequestKind::ResolveImportUri { key, authored_uri } => {
                let reader = self.custom_module_reader_by_handle(&key.handle)?;
                if authored_uri.starts_with("@") {
                    return Some(ModuleCompletion::ImportUri(
                        self.resolve_package_or_dep_import_uri(
                            &key.uri,
                            reader.is_hierarchical(&key.uri),
                            authored_uri,
                        ),
                    ));
                }
                if !has_uri_scheme(authored_uri.as_str().unwrap_or("")) {
                    if !reader.is_hierarchical(&key.uri) {
                        return Some(ModuleCompletion::ImportUri(Err(
                            ModuleHostError::EvalError {
                                message: format!(
                                    "Cannot resolve relative module URI `{authored_uri}` because enclosing module `{}` does not have hierarchical URIs.",
                                    key.uri
                                )
                                .into(),
                                hint: None,
                            },
                        )));
                    }
                    return Some(ModuleCompletion::ImportUri(
                        pkl_runtime::host::resolve_module_key_uri(authored_uri, &key.uri)
                            .map_err(|err| ModuleHostError::Unsupported(err.message)),
                    ));
                }
                None
            }
            _ => None,
        }
    }

    fn try_handle_custom_glob_request(&self, request: &GlobRequest) -> Option<GlobCompletion> {
        if self.custom_module_readers.is_empty() && self.custom_resource_readers.is_empty() {
            return None;
        }
        match &request.kind {
            GlobRequestKind::SelectResource { id, uri } => {
                let raw = uri.to_java_utf8();
                let (scheme, _) = raw.split_once(':')?;
                let (idx, reader) = self.find_custom_resource_reader(scheme)?;
                Some(GlobCompletion::Resource(Ok(ResourceReader {
                    id: *id,
                    scheme: reader.scheme().into(),
                    handle: format!("custom:resource:{idx}").into(),
                })))
            }
            GlobRequestKind::IsGlobbable { reader } => match reader {
                GlobReader::Module(key) => {
                    let r = self
                        .custom_module_reader_by_handle(&key.handle)
                        .or_else(|| {
                            self.find_custom_module_reader_by_uri(&key.uri)
                                .map(|(_, r)| r)
                        })?;
                    Some(GlobCompletion::Globbable(Ok(r.is_globbable(&key.uri))))
                }
                GlobReader::Resource(res) => {
                    let r = self
                        .custom_resource_reader_by_handle(&res.handle)
                        .or_else(|| {
                            self.find_custom_resource_reader(res.scheme.as_str().unwrap_or(""))
                                .map(|(_, r)| r)
                        })?;
                    Some(GlobCompletion::Globbable(Ok(r.is_globbable())))
                }
            },
            GlobRequestKind::IsHierarchical { reader } => match reader {
                GlobReader::Module(key) => {
                    let r = self
                        .custom_module_reader_by_handle(&key.handle)
                        .or_else(|| {
                            self.find_custom_module_reader_by_uri(&key.uri)
                                .map(|(_, r)| r)
                        })?;
                    Some(GlobCompletion::Hierarchical(
                        Ok(r.is_hierarchical(&key.uri)),
                    ))
                }
                GlobReader::Resource(res) => {
                    let r = self
                        .custom_resource_reader_by_handle(&res.handle)
                        .or_else(|| {
                            self.find_custom_resource_reader(res.scheme.as_str().unwrap_or(""))
                                .map(|(_, r)| r)
                        })?;
                    Some(GlobCompletion::Hierarchical(Ok(r.has_hierarchical_uris())))
                }
            },
            GlobRequestKind::FragmentPaths { reader } => {
                let (_, r) =
                    self.find_custom_resource_reader(reader.scheme.as_str().unwrap_or(""))?;
                let _ = r;
                Some(GlobCompletion::FragmentPaths(Ok(false)))
            }
            GlobRequestKind::HasElement { reader, uri } => {
                let r = self
                    .custom_resource_reader_by_handle(&reader.handle)
                    .or_else(|| {
                        let scheme = uri
                            .as_str()
                            .and_then(|s| s.split_once(':'))
                            .map(|(s, _)| s)
                            .unwrap_or(reader.scheme.as_str().unwrap_or(""));
                        self.find_custom_resource_reader(scheme).map(|(_, r)| r)
                    })?;
                if let Err(err) = self.check_resolve_resource_for_glob(uri) {
                    return Some(GlobCompletion::HasElement(Err(err.into())));
                }
                Some(GlobCompletion::HasElement(
                    r.has_element(uri).map_err(Into::into),
                ))
            }
            GlobRequestKind::ListElements { reader, uri } => match reader {
                GlobReader::Module(key) => {
                    let r = self
                        .custom_module_reader_by_handle(&key.handle)
                        .or_else(|| self.find_custom_module_reader_by_uri(uri).map(|(_, r)| r))?;
                    if let Err(err) = self.check_resolve_module(uri) {
                        return Some(GlobCompletion::Elements(Err(err.into())));
                    }
                    Some(GlobCompletion::Elements(
                        r.list_elements(uri).map_err(Into::into),
                    ))
                }
                GlobReader::Resource(res) => {
                    let r = self
                        .custom_resource_reader_by_handle(&res.handle)
                        .or_else(|| {
                            let scheme = uri
                                .as_str()
                                .and_then(|s| s.split_once(':'))
                                .map(|(s, _)| s)
                                .unwrap_or(res.scheme.as_str().unwrap_or(""));
                            self.find_custom_resource_reader(scheme).map(|(_, r)| r)
                        })?;
                    if let Err(err) = self.check_resolve_resource_for_glob(uri) {
                        return Some(GlobCompletion::Elements(Err(err.into())));
                    }
                    Some(GlobCompletion::Elements(
                        r.list_elements(uri).map_err(Into::into),
                    ))
                }
            },
        }
    }

    // =========================================================================
    // Unified Host Effect Dispatchers (`Read`, `Module`, `Glob`)
    // =========================================================================

    /// Handles a VM [`ReadRequest`], honoring any pre-resolved URI (such as triple-dot
    /// `read(".../...")` resolved against enclosing module hierarchy) before falling back
    /// to authored URI resolution in [`Self::handle_read`].
    pub fn handle_read_request(&self, req: &ReadRequest) -> Result<ReadResult, ReadFailure> {
        if let Some(resolved_uri) = &req.resolved_uri {
            if self.internal_pkl_binary_eval
                && resolved_uri.as_str() == Some("prop:pkl.outputFormat")
                && req.module_uri.as_ref().and_then(|u| u.as_str()) == Some("pkl:base")
            {
                return Ok(ReadResult::Text(PklString::from("pkl-binary")));
            }
            return self.handle_resolved_read(resolved_uri.clone());
        }
        self.handle_read(&req.uri, req.module_uri.as_ref())
    }

    /// Handles a resource read request across custom readers, external readers, `@dep`,
    /// `package:`, `projectpackage:`, `http:`, `https:`, `env:`, `prop:`, `file:`,
    /// `modulepath:`, `jar:file:`.
    pub fn handle_read(
        &self,
        authored_uri: &PklString,
        module_uri: Option<&PklString>,
    ) -> Result<ReadResult, ReadFailure> {
        let authored_raw = authored_uri.to_java_utf8();

        if self.internal_pkl_binary_eval
            && authored_raw == "prop:pkl.outputFormat"
            && module_uri.and_then(|u| u.as_str()) == Some("pkl:base")
        {
            return Ok(ReadResult::Text(PklString::from("pkl-binary")));
        }

        // 0. `@dep/...` dependency notation or relative read from hierarchical custom/external module
        let resolved_uri = if authored_raw.starts_with('@') {
            let empty_base = PklString::default();
            let base = module_uri.unwrap_or(&empty_base);
            let base_str = base.as_str().unwrap_or("");
            let hierarchical = self
                .find_custom_module_reader_by_uri(base)
                .map(|(_, r)| r.is_hierarchical(base))
                .unwrap_or_else(|| base_str.contains("://") || base_str.starts_with("file:/"));
            self.resolve_package_or_dep_import_uri(base, hierarchical, authored_uri)
                .map_err(module_err_to_read_failure)?
        } else if !has_uri_scheme(&authored_raw)
            && let Some(base) = module_uri
            && let Some((_, custom_mod)) = self.find_custom_module_reader_by_uri(base)
        {
            if !custom_mod.is_hierarchical(base) {
                return Err(ReadFailure::EvalError {
                    message: format!(
                        "Cannot resolve relative resource URI `{authored_raw}` because enclosing module `{}` does not have hierarchical URIs.",
                        base.to_java_utf8()
                    )
                    .into(),
                    hint: None,
                });
            }
            pkl_runtime::host::resolve_module_key_uri(authored_uri, base).map_err(|err| {
                ReadFailure::EvalError {
                    message: err.message.clone(),
                    hint: err.hint.clone(),
                }
            })?
        } else if !has_uri_scheme(&authored_raw)
            && let Some(base) = module_uri
            && let Some((base_scheme, _)) = base.as_str().and_then(|s| s.split_once(':'))
            && self
                .external_readers
                .module_schemes()
                .iter()
                .any(|s| s.eq_ignore_ascii_case(base_scheme))
        {
            let cap_req = ModuleRequest {
                id: 0,
                kind: ModuleRequestKind::Capabilities {
                    key: None,
                    module: pkl_runtime::modules::ModuleIdentity {
                        original_uri: base.clone(),
                        resolved_uri: base.clone(),
                    },
                },
            };
            let is_hierarchical = match self
                .external_readers
                .try_complete_module(&cap_req, |uri| self.check_resolve_module(uri))
            {
                Some(ModuleCompletion::Capabilities(Ok(caps))) => caps.hierarchical,
                Some(ModuleCompletion::Capabilities(Err(err))) => {
                    return Err(module_err_to_read_failure(err));
                }
                _ => false,
            };
            if !is_hierarchical {
                return Err(ReadFailure::EvalError {
                    message: format!(
                        "Cannot resolve relative resource URI `{authored_raw}` because enclosing module `{}` does not have hierarchical URIs.",
                        base.to_java_utf8()
                    )
                    .into(),
                    hint: None,
                });
            }
            pkl_runtime::host::resolve_module_key_uri(authored_uri, base).map_err(|err| {
                ReadFailure::EvalError {
                    message: err.message.clone(),
                    hint: err.hint.clone(),
                }
            })?
        } else {
            pkl_runtime::host::resolve_resource_read_uri(authored_uri, module_uri).map_err(
                |err| ReadFailure::EvalError {
                    message: err.message.clone(),
                    hint: err.hint.clone(),
                },
            )?
        };

        self.handle_resolved_read(resolved_uri)
    }

    fn handle_resolved_read(&self, resolved_uri: PklString) -> Result<ReadResult, ReadFailure> {
        let raw = resolved_uri.to_java_utf8();
        let scheme = raw.split_once(':').map(|(s, _)| s).unwrap_or("");

        // 0b. Custom resource readers FIRST (highest precedence: client/SPI readers can override built-ins).
        if let Some((_, custom_reader)) = self.find_custom_resource_reader(scheme) {
            self.check_read_resource(&resolved_uri)?;
            return custom_reader.read(&resolved_uri);
        }

        // 1. Registered external resource readers (last-registration precedence in `ResourceManager`)
        if let Some(ext_result) = self
            .external_readers
            .try_complete_read(&resolved_uri, |uri| self.check_read_resource(uri))
        {
            return ext_result;
        }

        // 2. `package:` / `projectpackage:`
        if scheme.eq_ignore_ascii_case("package") || scheme.eq_ignore_ascii_case("projectpackage") {
            return self.read_package_resource(&resolved_uri);
        }

        // 3. HTTP / HTTPS: defer SecurityManager check to HttpClient (post-rewrite + per redirect hop).
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            let bytes = self.http.fetch_resource(&raw, |hop_uri| {
                let hop_pkl: PklString = hop_uri.into();
                match self.check_read_resource(&hop_pkl) {
                    Ok(()) => Ok(()),
                    Err(ReadFailure::SecurityManagerException { message }) => Err(message
                        .unwrap_or_else(|| {
                            format!("Refusing to read resource `{hop_uri}`.").into()
                        })),
                    Err(other) => Err(format!("{other:?}").into()),
                }
            })?;
            return Ok(match bytes {
                Some(b) => ReadResult::Resource(Resource {
                    uri: resolved_uri,
                    bytes: b.into(),
                }),
                None => ReadResult::Missing,
            });
        }

        let mut verified_file_path: Option<PathBuf> = None;
        if self.custom_security.is_some() {
            self.check_read_resource(&resolved_uri)?;
            if scheme.eq_ignore_ascii_case("file") {
                let raw_path = file_uri_to_path(&resolved_uri)
                    .map_err(|msg| ReadFailure::SecurityManagerException { message: Some(msg) })?;
                let canon_path =
                    crate::fs::try_resolve_canonical_or_ancestor(&raw_path).map_err(|()| {
                        ReadFailure::SecurityManagerException {
                            message: Some(pkl_runtime::host::security::root_dir_denied_message(
                                &resolved_uri,
                                true,
                            )),
                        }
                    })?;
                let canon_uri = path_to_file_uri(&canon_path);
                if canon_uri != resolved_uri {
                    self.check_read_resource(&canon_uri)?;
                }
                verified_file_path = Some(canon_path);
            } else if scheme.eq_ignore_ascii_case("jar")
                && let Some((archive_uri, entry)) = split_jar_uri_lossless(&resolved_uri)
                && has_scheme_ignore_ascii_case(&archive_uri, "file:")
            {
                let raw_path = file_uri_to_path(&archive_uri)
                    .map_err(|msg| ReadFailure::SecurityManagerException { message: Some(msg) })?;
                let canon_path =
                    crate::fs::try_resolve_canonical_or_ancestor(&raw_path).map_err(|()| {
                        ReadFailure::SecurityManagerException {
                            message: Some(pkl_runtime::host::security::root_dir_denied_message(
                                &resolved_uri,
                                true,
                            )),
                        }
                    })?;
                let canon_jar = PklString::from("jar:")
                    .concat(&path_to_file_uri(&canon_path))
                    .concat(&PklString::from("!/"))
                    .concat(&entry);
                if canon_jar != resolved_uri {
                    self.check_read_resource(&canon_jar)?;
                }
            }
        }

        // 4. Scalar `env:` / `prop:` + SecurityPolicy check BEFORE `noResourceReaderRegistered` (`ResourceManager.java:105-118`).
        if let Some(scalar) = try_configured_scalar_read_with_policy(
            &resolved_uri,
            &self.properties,
            &self.environment,
            self.fs.policy(),
        )? {
            return Ok(scalar);
        }

        // 5. `file:`
        if scheme.eq_ignore_ascii_case("file") {
            let bytes_opt = if let Some(ref verified) = verified_file_path {
                self.fs
                    .read_file_resource_from_verified_path(verified, &resolved_uri)?
            } else {
                self.fs.read_file_resource(&resolved_uri)?
            };
            return Ok(match bytes_opt {
                Some(bytes) => ReadResult::Resource(Resource {
                    uri: resolved_uri,
                    bytes: bytes.into(),
                }),
                None => ReadResult::Missing,
            });
        }

        // 6. `modulepath:`
        if scheme.eq_ignore_ascii_case("modulepath") {
            return Ok(
                match self.modulepath.read_resource(&resolved_uri, &self.fs)? {
                    Some(bytes) => ReadResult::Resource(Resource {
                        uri: resolved_uri,
                        bytes: bytes.into(),
                    }),
                    None => ReadResult::Missing,
                },
            );
        }

        // 7. `jar:file:` (`UrlResource`)
        if scheme.eq_ignore_ascii_case("jar") {
            return Ok(match read_generic_jar_resource(&resolved_uri, &self.fs)? {
                Some(bytes) => ReadResult::Resource(Resource {
                    uri: resolved_uri,
                    bytes: bytes.into(),
                }),
                None => ReadResult::Missing,
            });
        }

        // 8. Unregistered scheme (already passed SecurityPolicy above -> `noResourceReaderRegistered`).
        Err(ReadFailure::EvalError {
            message: format!("No resource reader is registered for scheme `{scheme}`.").into(),
            hint: None,
        })
    }

    /// Handles a typed `ModuleRequest` across custom readers, external readers, `pkl:`,
    /// `package:`, `projectpackage:`, `file:`, `modulepath:`, `jar:file:`, `http:`, `https:`.
    pub fn handle_module_request(&self, request: &ModuleRequest) -> ModuleCompletion {
        self.handle_module_request_inner(request, false)
    }

    fn handle_module_request_inner(
        &self,
        request: &ModuleRequest,
        allow_internal_synthetic_repl: bool,
    ) -> ModuleCompletion {
        // 0. Custom in-process / client module readers FIRST.
        if let Some(completion) = self.try_handle_custom_module_request(request) {
            return completion;
        }

        // 1. Registered external module readers (`CliCommand.kt:264-275`).
        if let Some(completion) = self
            .external_readers
            .try_complete_module(request, |uri| self.check_resolve_module(uri))
        {
            return completion;
        }

        // 2. `@dep/...`, `package:`, `projectpackage:` import URI resolution (session-owned, zero thread_local!).
        if let ModuleRequestKind::ResolveImportUri { key, authored_uri } = &request.kind
            && (authored_uri.starts_with("@") || has_package_scheme(&key.uri))
        {
            let uri_str = key.uri.as_str().unwrap_or("");
            let is_hierarchical = key.kind == ModuleKeyKind::StandardFile
                || key.kind == ModuleKeyKind::StandardHttp
                || uri_str.contains("://")
                || has_scheme_ignore_ascii_case(&key.uri, "file:/")
                || has_scheme_ignore_ascii_case(&key.uri, "modulepath:");
            return ModuleCompletion::ImportUri(self.resolve_package_or_dep_import_uri(
                &key.uri,
                is_hierarchical,
                authored_uri,
            ));
        }

        // 3. Check `jar:file:` -> `modulepath:` roundtrip on SelectKey BEFORE standard_keys.
        if let ModuleRequestKind::SelectKey { id, uri, .. } = &request.kind
            && has_scheme_ignore_ascii_case(uri, "jar:file:")
        {
            match self.modulepath.modulepath_uri_for_jar(uri) {
                Ok(Some(mp_uri)) => {
                    return ModuleCompletion::KeySelected(Ok(ModuleKey {
                        id: *id,
                        uri: mp_uri,
                        kind: ModuleKeyKind::Host,
                        handle: "builtin:modulepath".into(),
                    }));
                }
                Ok(None) => {}
                Err(err) => return ModuleCompletion::KeySelected(Err(err)),
            }
        }

        // 4. Import trust-level check via configurable SecurityPolicy or CustomSecurityChecker.
        if let ModuleRequestKind::CheckImport {
            importer,
            import_uri,
        } = &request.kind
        {
            return ModuleCompletion::ImportChecked(
                self.check_import_module(&importer.original_uri, import_uri),
            );
        }

        // 5. Intercept `package:` / `projectpackage:` Resolve/ResolveKey/LoadSource/HasElement
        //    BEFORE `standard_key_completion_with_policy` so we use our session-owned
        //    `PackageResolver` + `ProjectDependenciesManager` (zero `thread_local!`).
        match &request.kind {
            ModuleRequestKind::Resolve { key, .. } if has_package_scheme(&key.uri) => {
                return ModuleCompletion::Resolved(self.resolve_package_module_key(&key.uri));
            }
            ModuleRequestKind::ResolveKey {
                key,
                resolved_key_id,
                ..
            } if has_package_scheme(&key.uri) => {
                return ModuleCompletion::KeyResolved(
                    self.resolve_package_module_key(&key.uri)
                        .map(|module| ResolvedModuleKey {
                            id: *resolved_key_id,
                            key: key.clone(),
                            handle: PklString::default(),
                            module,
                        }),
                );
            }
            ModuleRequestKind::LoadSource { resolved, .. }
                if has_package_scheme(&resolved.original_uri)
                    || has_package_scheme(&resolved.resolved_uri) =>
            {
                return ModuleCompletion::Source(self.load_module_source(resolved));
            }
            ModuleRequestKind::Capabilities { key, module }
                if {
                    let u = key.as_ref().map(|k| &k.uri).unwrap_or(&module.original_uri);
                    has_package_scheme(u)
                } =>
            {
                // Mirrors `ModuleKeys.AbstractPackage` (`ModuleKeys.java:598-610`):
                // `isLocal() == true`, `hasHierarchicalUris() == true`, `hasFragmentPaths() == true`.
                return ModuleCompletion::Capabilities(Ok(ModuleCapabilities {
                    local: true,
                    hierarchical: true,
                    fragment_paths: true,
                }));
            }
            ModuleRequestKind::HasElement { element_uri, .. }
                if has_package_scheme(element_uri) =>
            {
                return ModuleCompletion::HasElement(self.package_has_element(element_uri, false));
            }
            _ => {}
        }

        // 6. Synthetic inline/query modules (`ModuleKeys.Synthetic.resolve`, `ModuleKeys.java:250-254`)
        // and standard-library modules (`ModuleKeys.StandardLibrary.resolve`, `ModuleKeys.java:293-297`)
        // must pass `SecurityManager.checkResolveModule(uri)` before `default_completion` resolves them.
        match &request.kind {
            ModuleRequestKind::Resolve { key, .. }
                if matches!(
                    key.kind,
                    ModuleKeyKind::Synthetic | ModuleKeyKind::StandardLibrary
                ) =>
            {
                if let Err(err) = self.check_resolve_module(&key.uri) {
                    return ModuleCompletion::Resolved(Err(err));
                }
            }
            ModuleRequestKind::ResolveKey { key, phase, .. }
                if matches!(
                    key.kind,
                    ModuleKeyKind::Synthetic | ModuleKeyKind::StandardLibrary
                ) =>
            {
                let skip_internal_repl = allow_internal_synthetic_repl
                    && key.kind == ModuleKeyKind::Synthetic
                    && key.uri == "repl:text"
                    && matches!(
                        phase,
                        pkl_runtime::modules::ResolutionPhase::Primary
                            | pkl_runtime::modules::ResolutionPhase::Query
                    );
                if !skip_internal_repl && let Err(err) = self.check_resolve_module(&key.uri) {
                    return ModuleCompletion::KeyResolved(Err(err));
                }
            }
            _ => {}
        }

        // 7. Builtin stdlib (`pkl:`) and default URI resolution.
        if let Some(completion) = default_completion(request) {
            return completion;
        }

        // 8. Policy-aware standard key selection & capabilities.
        if let Some(completion) = standard_key_completion_with_policy(request, self.fs.policy()) {
            return completion;
        }

        // 9. Native I/O phases.
        match &request.kind {
            ModuleRequestKind::SelectKey { .. } => {
                ModuleCompletion::KeySelected(Err(ModuleHostError::NoLoader))
            }
            ModuleRequestKind::Capabilities { module, key } => {
                let uri = key.as_ref().map(|k| &k.uri).unwrap_or(&module.original_uri);
                let lower = uri.to_java_utf8().to_ascii_lowercase();
                if lower.starts_with("jar:file:") {
                    ModuleCompletion::Capabilities(Ok(ModuleCapabilities {
                        local: true,
                        hierarchical: true,
                        fragment_paths: false,
                    }))
                } else {
                    ModuleCompletion::Capabilities(Ok(ModuleCapabilities {
                        local: false,
                        hierarchical: false,
                        fragment_paths: false,
                    }))
                }
            }
            ModuleRequestKind::HasElement {
                key,
                module,
                element_uri,
            } => {
                if self.custom_security.is_some() {
                    if let Err(err) = self.check_resolve_module(element_uri) {
                        return ModuleCompletion::HasElement(Err(err));
                    }
                    if has_scheme_ignore_ascii_case(element_uri, "file:")
                        && let Ok(raw_path) = file_uri_to_path(element_uri)
                    {
                        let canon_path =
                            match crate::fs::try_resolve_canonical_or_ancestor(&raw_path) {
                                Ok(p) => p,
                                Err(()) => {
                                    return ModuleCompletion::HasElement(Err(
                                    ModuleHostError::SecurityManagerException {
                                        message: Some(
                                            pkl_runtime::host::security::root_dir_denied_message(
                                                element_uri,
                                                false,
                                            ),
                                        ),
                                    },
                                ));
                                }
                            };
                        let canon_uri = path_to_file_uri(&canon_path);
                        if canon_uri != *element_uri
                            && let Err(err) = self.check_resolve_module(&canon_uri)
                        {
                            return ModuleCompletion::HasElement(Err(err));
                        }
                    }
                }
                let is_modulepath = key
                    .as_ref()
                    .is_some_and(|k| k.handle == "builtin:modulepath")
                    || has_scheme_ignore_ascii_case(&module.original_uri, "modulepath:")
                    || has_scheme_ignore_ascii_case(element_uri, "modulepath:");
                let result = if is_modulepath {
                    self.modulepath.has_element(element_uri, &self.fs, false)
                } else if has_scheme_ignore_ascii_case(element_uri, "file:") {
                    self.fs.has_element(element_uri, false)
                } else {
                    Ok(false)
                };
                ModuleCompletion::HasElement(result)
            }
            ModuleRequestKind::Resolve { key, .. } => {
                ModuleCompletion::Resolved(self.resolve_module_key(key))
            }
            ModuleRequestKind::ResolveKey {
                key,
                resolved_key_id,
                ..
            } => ModuleCompletion::KeyResolved(self.resolve_module_key(key).map(|module| {
                ResolvedModuleKey {
                    id: *resolved_key_id,
                    key: key.clone(),
                    handle: PklString::default(),
                    module,
                }
            })),
            ModuleRequestKind::LoadSource { resolved, .. } => {
                ModuleCompletion::Source(self.load_module_source(resolved))
            }
            _ => pkl_runtime::modules::unsupported_completion(request),
        }
    }

    fn resolve_module_key(&self, key: &ModuleKey) -> Result<ResolvedModule, ModuleHostError> {
        // `modulepath:`
        if key.handle == "builtin:modulepath"
            || has_scheme_ignore_ascii_case(&key.uri, "modulepath:")
        {
            if self.custom_security.is_some() {
                self.check_resolve_module(&key.uri)?;
            }
            let (resolved, bytes) = self.modulepath.resolve_module(&key.uri, &self.fs)?;
            self.stage_source(&resolved.resolved_uri, bytes);
            return Ok(resolved);
        }

        // `file:`
        if key.kind == ModuleKeyKind::StandardFile
            || has_scheme_ignore_ascii_case(&key.uri, "file:")
        {
            if self.custom_security.is_some() {
                self.check_resolve_module(&key.uri)?;
            }
            let (resolved, real_path) = self.fs.resolve_file_module(&key.uri)?;
            if self.custom_security.is_some() && resolved.resolved_uri != key.uri {
                self.check_resolve_module(&resolved.resolved_uri)?;
            }
            let mut paths = self
                .resolved_file_paths
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((_, existing)) = paths.iter_mut().find(|(k, _)| *k == resolved.resolved_uri)
            {
                *existing = real_path;
            } else {
                paths.push((resolved.resolved_uri.clone(), real_path));
            }
            return Ok(resolved);
        }

        // `http:` / `https:`
        if key.kind == ModuleKeyKind::StandardHttp
            || has_scheme_ignore_ascii_case(&key.uri, "http:")
            || has_scheme_ignore_ascii_case(&key.uri, "https:")
        {
            let raw = key.uri.to_java_utf8();
            let bytes = self.http.fetch_module(&raw, |hop_uri| {
                let hop_pkl: PklString = hop_uri.into();
                match self.check_resolve_module(&hop_pkl) {
                    Ok(()) => Ok(()),
                    Err(ModuleHostError::SecurityManagerException { message }) => Err(message
                        .unwrap_or_else(|| format!("Refusing to load module `{hop_uri}`.").into())),
                    Err(other) => Err(format!("{other:?}").into()),
                }
            })?;
            // `ModuleKeys.Http.resolve` keeps original `uri` (`ResolvedModuleKeys.virtual(this, uri, ...)`).
            let resolved = ResolvedModule {
                original_uri: key.uri.clone(),
                resolved_uri: key.uri.clone(),
                source_uri: key.uri.clone(),
            };
            self.stage_source(&resolved.resolved_uri, bytes);
            return Ok(resolved);
        }

        // `jar:file:` (`ModuleKeys.GenericUrl`)
        if has_scheme_ignore_ascii_case(&key.uri, "jar:file:") {
            if self.custom_security.is_some() {
                self.check_resolve_module(&key.uri)?;
            }
            let (resolved, bytes) = resolve_generic_jar_module(&key.uri, &self.fs)?;
            if self.custom_security.is_some() && resolved.resolved_uri != key.uri {
                self.check_resolve_module(&resolved.resolved_uri)?;
            }
            self.stage_source(&resolved.resolved_uri, bytes);
            return Ok(resolved);
        }

        Err(ModuleHostError::NoLoader)
    }

    fn stage_source(&self, resolved_uri: &PklString, bytes: Vec<u8>) {
        let mut staged = self
            .staged_sources
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        staged.insert(resolved_uri.clone(), bytes);
    }

    fn load_module_source(
        &self,
        resolved: &ResolvedModule,
    ) -> Result<ModuleSource, ModuleHostError> {
        if has_scheme_ignore_ascii_case(&resolved.resolved_uri, "file:") {
            let staged_path = {
                let mut paths = self
                    .resolved_file_paths
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                paths
                    .iter()
                    .position(|(k, _)| *k == resolved.resolved_uri)
                    .map(|idx| paths.swap_remove(idx).1)
            };
            if let Some(real_path) = staged_path {
                let bytes = self.fs.read_file_module_bytes(&real_path)?;
                let text = String::from_utf8(bytes)
                    .map_err(|err| ModuleHostError::Io(IoFailure::from(err.to_string())))?;
                return Ok(ModuleSource {
                    text: SourceText::from(text),
                    inferred_name: PklString::default(),
                });
            }
        }
        let bytes_opt = {
            let mut staged = self
                .staged_sources
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let from_resolved = staged.remove(&resolved.resolved_uri);
            let from_original = if resolved.original_uri != resolved.resolved_uri {
                staged.remove(&resolved.original_uri)
            } else {
                None
            };
            from_resolved.or(from_original)
        };
        let bytes = match bytes_opt {
            Some(b) => b,
            None if resolved.resolved_uri.starts_with("file:") => {
                let real_path = self.fs.resolve_file_module(&resolved.resolved_uri)?.1;
                self.fs.read_file_module_bytes(&real_path)?
            }
            None => return Err(ModuleHostError::NotFound),
        };
        let text = String::from_utf8(bytes)
            .map_err(|err| ModuleHostError::Io(IoFailure::from(err.to_string())))?;
        let inferred_name = if resolved.original_uri.starts_with("package:")
            || resolved.original_uri.starts_with("projectpackage:")
        {
            infer_name_for_uri(&resolved.original_uri.to_java_utf8())
        } else {
            PklString::default()
        };
        Ok(ModuleSource {
            text: SourceText::from(text),
            inferred_name,
        })
    }

    /// Handles a typed `GlobRequest` across custom readers, external readers, `package:`,
    /// `projectpackage:`, `file:`, `env:`, `prop:`, `modulepath:`, `http:`, `https:`.
    pub fn handle_glob_request(&self, request: &GlobRequest) -> GlobCompletion {
        // 0. Custom in-process / client module and resource readers FIRST.
        if let Some(completion) = self.try_handle_custom_glob_request(request) {
            return completion;
        }

        // 1. Registered external module/resource readers.
        if let Some(completion) = self.external_readers.try_complete_glob(
            request,
            |uri| self.check_resolve_module(uri),
            |uri| self.check_resolve_resource_for_glob(uri),
        ) {
            return completion;
        }

        // 2. `package:` / `projectpackage:` BEFORE `configured_completion_with_policy`
        //    (otherwise `StandardGenericUrl` marks package modules as non-globbable!).
        match &request.kind {
            GlobRequestKind::SelectResource { id, uri }
                if uri.starts_with("package:") || uri.starts_with("projectpackage:") =>
            {
                let scheme = if uri.starts_with("package:") {
                    "package"
                } else {
                    "projectpackage"
                };
                return GlobCompletion::Resource(Ok(ResourceReader {
                    id: *id,
                    scheme: scheme.into(),
                    handle: format!("builtin:{scheme}").into(),
                }));
            }
            GlobRequestKind::IsGlobbable { reader } if is_package_glob_reader(reader) => {
                return GlobCompletion::Globbable(Ok(true));
            }
            GlobRequestKind::IsHierarchical { reader } if is_package_glob_reader(reader) => {
                return GlobCompletion::Hierarchical(Ok(true));
            }
            GlobRequestKind::FragmentPaths { reader }
                if reader.scheme == "package" || reader.scheme == "projectpackage" =>
            {
                return GlobCompletion::FragmentPaths(Ok(true));
            }
            GlobRequestKind::HasElement { reader, uri }
                if uri.starts_with("package:")
                    || uri.starts_with("projectpackage:")
                    || reader.scheme == "package"
                    || reader.scheme == "projectpackage" =>
            {
                return GlobCompletion::HasElement(
                    self.package_has_element(uri, true).map_err(Into::into),
                );
            }
            GlobRequestKind::ListElements { reader, uri }
                if uri.starts_with("package:")
                    || uri.starts_with("projectpackage:")
                    || is_package_glob_reader(reader) =>
            {
                let is_resource = matches!(reader, GlobReader::Resource(_));
                return GlobCompletion::Elements(
                    self.package_list_elements(uri, is_resource)
                        .map_err(Into::into),
                );
            }
            _ => {}
        }

        // 3. Builtin configured `env:`, `prop:`, and non-package capability metadata.
        // Enforce CustomSecurityChecker BEFORE configured `env:`/`prop:` globbing so
        // `self.fs.policy()` (allow-all when custom security is active) cannot bypass it.
        if self.custom_security.is_some() {
            match &request.kind {
                GlobRequestKind::HasElement { uri, .. }
                    if has_scheme_ignore_ascii_case(uri, "env:")
                        || has_scheme_ignore_ascii_case(uri, "prop:") =>
                {
                    if let Err(err) = self.check_resolve_resource_for_glob(uri) {
                        return GlobCompletion::HasElement(Err(err.into()));
                    }
                }
                GlobRequestKind::ListElements { uri, .. }
                    if has_scheme_ignore_ascii_case(uri, "env:")
                        || has_scheme_ignore_ascii_case(uri, "prop:") =>
                {
                    if let Err(err) = self.check_resolve_resource_for_glob(uri) {
                        return GlobCompletion::Elements(Err(err.into()));
                    }
                }
                _ => {}
            }
        }
        if let Some(completion) = configured_completion_with_policy(
            request,
            &self.properties,
            &self.environment,
            self.fs.policy(),
        ) {
            return completion;
        }

        // 4. Native `file:` / `modulepath:` glob phases.
        match &request.kind {
            GlobRequestKind::IsGlobbable {
                reader: GlobReader::Module(key),
            } => {
                let globbable = key.kind == ModuleKeyKind::StandardFile
                    || has_scheme_ignore_ascii_case(&key.uri, "file:")
                    || has_scheme_ignore_ascii_case(&key.uri, "package:")
                    || has_scheme_ignore_ascii_case(&key.uri, "projectpackage:");
                GlobCompletion::Globbable(Ok(globbable))
            }
            GlobRequestKind::IsHierarchical {
                reader: GlobReader::Module(key),
            } => {
                let hierarchical = key.kind == ModuleKeyKind::StandardFile
                    || key.handle == "builtin:modulepath"
                    || has_scheme_ignore_ascii_case(&key.uri, "file:")
                    || has_scheme_ignore_ascii_case(&key.uri, "modulepath:")
                    || has_scheme_ignore_ascii_case(&key.uri, "http:")
                    || has_scheme_ignore_ascii_case(&key.uri, "https:")
                    || has_scheme_ignore_ascii_case(&key.uri, "package:")
                    || has_scheme_ignore_ascii_case(&key.uri, "projectpackage:");
                GlobCompletion::Hierarchical(Ok(hierarchical))
            }
            GlobRequestKind::HasElement { uri, .. } => {
                let mut verified_file_path: Option<PathBuf> = None;
                if self.custom_security.is_some() {
                    if let Err(err) = self.check_resolve_resource_for_glob(uri) {
                        return GlobCompletion::HasElement(Err(err.into()));
                    }
                    if has_scheme_ignore_ascii_case(uri, "file:") {
                        let raw_path = match file_uri_to_path(uri) {
                            Ok(p) => p,
                            Err(msg) => {
                                return GlobCompletion::HasElement(Err(
                                    ModuleHostError::SecurityManagerException {
                                        message: Some(msg),
                                    }
                                    .into(),
                                ));
                            }
                        };
                        let canon_path =
                            match crate::fs::try_resolve_canonical_or_ancestor(&raw_path) {
                                Ok(p) => p,
                                Err(()) => {
                                    return GlobCompletion::HasElement(Err(
                                    ModuleHostError::SecurityManagerException {
                                        message: Some(
                                            pkl_runtime::host::security::root_dir_denied_message(
                                                uri, true,
                                            ),
                                        ),
                                    }
                                    .into(),
                                ));
                                }
                            };
                        let canon_uri = path_to_file_uri(&canon_path);
                        if canon_uri != *uri
                            && let Err(err) = self.check_resolve_resource_for_glob(&canon_uri)
                        {
                            return GlobCompletion::HasElement(Err(err.into()));
                        }
                        verified_file_path = Some(canon_path);
                    }
                }
                let result = if has_scheme_ignore_ascii_case(uri, "file:") {
                    if let Some(ref verified) = verified_file_path {
                        Ok(verified.exists())
                    } else {
                        self.fs.has_element(uri, true).map_err(Into::into)
                    }
                } else if has_scheme_ignore_ascii_case(uri, "modulepath:") {
                    self.modulepath
                        .has_element(uri, &self.fs, true)
                        .map_err(Into::into)
                } else {
                    Err(GlobHostError::Failure(ModuleHostError::Unsupported(
                        format!("Unsupported glob hasElement for `{uri}`.").into(),
                    )))
                };
                GlobCompletion::HasElement(result)
            }
            GlobRequestKind::ListElements { reader, uri } => {
                let is_resource = matches!(reader, GlobReader::Resource(_));
                let mut verified_file_path: Option<PathBuf> = None;
                if self.custom_security.is_some() {
                    let check = |target: &PklString| {
                        if is_resource {
                            self.check_resolve_resource_for_glob(target)
                        } else {
                            self.check_resolve_module(target)
                        }
                    };
                    if let Err(err) = check(uri) {
                        return GlobCompletion::Elements(Err(err.into()));
                    }
                    if has_scheme_ignore_ascii_case(uri, "file:") {
                        let raw_path = match file_uri_to_path(uri) {
                            Ok(p) => p,
                            Err(msg) => {
                                return GlobCompletion::Elements(Err(
                                    ModuleHostError::SecurityManagerException {
                                        message: Some(msg),
                                    }
                                    .into(),
                                ));
                            }
                        };
                        let canon_path =
                            match crate::fs::try_resolve_canonical_or_ancestor(&raw_path) {
                                Ok(p) => p,
                                Err(()) => {
                                    return GlobCompletion::Elements(Err(
                                    ModuleHostError::SecurityManagerException {
                                        message: Some(
                                            pkl_runtime::host::security::root_dir_denied_message(
                                                uri,
                                                is_resource,
                                            ),
                                        ),
                                    }
                                    .into(),
                                ));
                                }
                            };
                        let canon_uri = path_to_file_uri(&canon_path);
                        if canon_uri != *uri
                            && let Err(err) = check(&canon_uri)
                        {
                            return GlobCompletion::Elements(Err(err.into()));
                        }
                        verified_file_path = Some(canon_path);
                    }
                }
                let result = if has_scheme_ignore_ascii_case(uri, "file:") {
                    if let Some(ref verified) = verified_file_path {
                        self.fs
                            .list_elements_from_verified_path(verified, uri, is_resource)
                            .map_err(Into::into)
                    } else {
                        self.fs.list_elements(uri, is_resource).map_err(Into::into)
                    }
                } else {
                    Err(GlobHostError::Failure(ModuleHostError::Unsupported(
                        format!("Unsupported glob listElements for `{uri}`.").into(),
                    )))
                };
                GlobCompletion::Elements(result)
            }
            _ => unsupported_glob_completion(request),
        }
    }
}

impl Drop for NativeHost {
    fn drop(&mut self) {
        self.close();
    }
}

/// Helper to check whether a `RuntimeError` is a timeout failure (`ErrorKind::Timeout`).
pub fn is_timeout_error(err: &RuntimeError) -> bool {
    err.kind == ErrorKind::Timeout
}

fn sanitized_eval_options(options: &ModuleEvalOptions) -> ModuleEvalOptions {
    ModuleEvalOptions {
        no_project: true,
        no_cache: true,
        settings: "pkl:settings".into(),
        ..options.clone()
    }
}

fn is_package_glob_reader(reader: &GlobReader) -> bool {
    match reader {
        GlobReader::Module(key) => {
            key.uri.starts_with("package:") || key.uri.starts_with("projectpackage:")
        }
        GlobReader::Resource(r) => r.scheme == "package" || r.scheme == "projectpackage",
    }
}

fn has_uri_scheme(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn map_package_uri_error(failure: PackageUriError) -> ModuleHostError {
    match failure.failure {
        PackageUriFailure::Unsupported(reason) => ModuleHostError::Unsupported(reason),
        _ => ModuleHostError::UriSyntax {
            reason: failure.reason(),
        },
    }
}

fn read_failure_to_module_err(err: ReadFailure) -> ModuleHostError {
    match err {
        ReadFailure::SecurityManagerException { message } => {
            ModuleHostError::SecurityManagerException { message }
        }
        ReadFailure::HttpClientException { message } => {
            ModuleHostError::HttpClientException { message }
        }
        ReadFailure::ExternalReaderProcess { message } => {
            ModuleHostError::ExternalReaderProcess { message }
        }
        ReadFailure::UriSyntax { reason } => ModuleHostError::UriSyntax { reason },
        ReadFailure::EvalError { message, hint } => ModuleHostError::EvalError { message, hint },
        ReadFailure::Io(io) => ModuleHostError::Io(io),
    }
}

fn module_err_to_read_failure(err: ModuleHostError) -> ReadFailure {
    match err {
        ModuleHostError::SecurityManagerException { message } => {
            ReadFailure::SecurityManagerException { message }
        }
        ModuleHostError::HttpClientException { message } => {
            ReadFailure::HttpClientException { message }
        }
        ModuleHostError::ExternalReaderProcess { message } => {
            ReadFailure::ExternalReaderProcess { message }
        }
        ModuleHostError::UriSyntax { reason } => ReadFailure::UriSyntax { reason },
        ModuleHostError::EvalError { message, hint } => ReadFailure::EvalError { message, hint },
        ModuleHostError::Io(io) => ReadFailure::Io(io),
        ModuleHostError::NotFound => ReadFailure::Io(IoFailure::new(None)),
        other => ReadFailure::Io(IoFailure::from(format!("{other:?}"))),
    }
}

fn is_valid_rfc3986_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn has_scheme_ignore_ascii_case(uri: &PklString, prefix: &str) -> bool {
    if let Some(s) = uri.as_str() {
        return s
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix));
    }
    // Lossless path for URIs holding unpaired surrogates (`prefix` is ASCII).
    let mut units = uri.encode_utf16();
    prefix.bytes().all(|expected| {
        units
            .next()
            .and_then(|unit| u8::try_from(unit).ok())
            .is_some_and(|actual| actual.eq_ignore_ascii_case(&expected))
    })
}

/// Splits `jar:<archive-uri>!/<entry>` without losing unpaired surrogates.
fn split_jar_uri_lossless(uri: &PklString) -> Option<(PklString, PklString)> {
    if !has_scheme_ignore_ascii_case(uri, "jar:") {
        return None;
    }
    let units: Vec<u16> = uri.encode_utf16().collect();
    let bang = (4..units.len().saturating_sub(1))
        .find(|&i| units[i] == u16::from(b'!') && units[i + 1] == u16::from(b'/'))?;
    Some((
        PklString::from_utf16(units[4..bang].to_vec()),
        PklString::from_utf16(units[bang + 2..].to_vec()),
    ))
}

fn has_package_scheme(uri: &PklString) -> bool {
    has_scheme_ignore_ascii_case(uri, "package:")
        || has_scheme_ignore_ascii_case(uri, "projectpackage:")
}

#[derive(Clone, Copy, Debug)]
struct DriveOptions {
    has_timeout: bool,
    lazy_scoped_cancel: bool,
    allow_internal_synthetic_repl: bool,
    reported_timeout_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalProjectAssetCheck {
    Module,
    ResourceRead,
    ResourceGlob,
}

fn read_local_module_bytes(path: &Path) -> Result<Vec<u8>, ModuleHostError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(ModuleHostError::NotFound);
        }
        Err(err) => return Err(ModuleHostError::Io(err.to_string().into())),
    };
    if crate::fs::is_symlink_or_junction(path, &meta) {
        return Err(ModuleHostError::SecurityManagerException {
            message: Some("Refusing to follow symlink during local project package read.".into()),
        });
    }
    if meta.is_dir() {
        return Err(ModuleHostError::Io("Is a directory".into()));
    }
    let mut file = open_file_nofollow(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ModuleHostError::NotFound
        } else {
            ModuleHostError::Io(err.to_string().into())
        }
    })?;
    crate::fs::read_file_bounded(&mut file)
        .map_err(|err| ModuleHostError::Io(err.to_string().into()))
}

fn read_local_project_resource(
    path: &Path,
    fallback_uri: &PklString,
) -> Result<ReadResult, ReadFailure> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(ReadResult::Missing),
        Err(err) => return Err(ReadFailure::Io(err.to_string().into())),
    };
    if crate::fs::is_symlink_or_junction(path, &meta) {
        return Err(ReadFailure::SecurityManagerException {
            message: Some(
                "Refusing to follow symlink during local project package resource read.".into(),
            ),
        });
    }
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let resource_uri = if canonical.is_absolute() {
        path_to_file_uri(&canonical)
    } else {
        fallback_uri.clone()
    };
    if meta.is_dir() {
        let entries = std::fs::read_dir(path).map_err(|e| ReadFailure::Io(e.to_string().into()))?;
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let ep = entry.path();
            let is_link = std::fs::symlink_metadata(&ep)
                .map(|m| crate::fs::is_symlink_or_junction(&ep, &m))
                .unwrap_or(true);
            if !is_link {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort_by(|a, b| {
            a.to_lowercase()
                .cmp(&b.to_lowercase())
                .then_with(|| a.cmp(b))
        });
        let mut out = String::new();
        for name in names {
            out.push_str(&name);
            out.push('\n');
        }
        return Ok(ReadResult::Resource(Resource {
            uri: resource_uri,
            bytes: out.into_bytes().into(),
        }));
    }
    let mut file = match open_file_nofollow(path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(ReadResult::Missing),
        Err(err) => return Err(ReadFailure::Io(err.to_string().into())),
    };
    let bytes = crate::fs::read_file_bounded(&mut file)
        .map_err(|err| ReadFailure::Io(err.to_string().into()))?;
    Ok(ReadResult::Resource(Resource {
        uri: resource_uri,
        bytes: bytes.into(),
    }))
}

fn list_local_dir_elements(dir_path: &Path) -> Result<Vec<PathElement>, ModuleHostError> {
    match std::fs::symlink_metadata(dir_path) {
        Ok(m) if crate::fs::is_symlink_or_junction(dir_path, &m) => return Ok(Vec::new()),
        Ok(_) => {}
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Vec::new());
        }
        Err(err) => return Err(ModuleHostError::Io(err.to_string().into())),
    }
    let entries = match std::fs::read_dir(dir_path) {
        Ok(e) => e,
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Vec::new());
        }
        Err(err) => return Err(ModuleHostError::Io(err.to_string().into())),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| ModuleHostError::Io(err.to_string().into()))?;
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if crate::fs::is_symlink_or_junction(&path, &meta) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        out.push(PathElement {
            name: name.into(),
            is_directory: meta.is_dir(),
        });
    }
    Ok(out)
}

fn infer_name_for_uri(uri: &str) -> PklString {
    let has_fragment_paths = uri.starts_with("package:") || uri.starts_with("projectpackage:");
    if has_fragment_paths {
        let slice = uri.rsplit('#').next().unwrap_or(uri);
        let leaf = slice.rsplit('/').next().unwrap_or(slice);
        let decoded = pkl_runtime::packages::zip::percent_decode(leaf);
        let stem = decoded.strip_suffix(".pkl").unwrap_or(&decoded);
        return if stem.is_empty() {
            PklString::from("module")
        } else {
            PklString::from(stem)
        };
    }

    // Mirror `IoUtils.doInferModuleName(URI)` (`IoUtils.java:289-297`):
    // opaque URIs (scheme-specific part does not start with `/`, e.g. `repl:text`,
    // `pkl:base`) drop any trailing `:version` segment and take the last `.`-segment.
    if let Some((_scheme, ssp)) = uri.split_once(':')
        && !ssp.starts_with('/')
    {
        let ssp_no_frag = ssp.split('#').next().unwrap_or(ssp);
        let without_ver = ssp_no_frag
            .rsplit_once(':')
            .map_or(ssp_no_frag, |(head, _)| head);
        let last_seg = without_ver.rsplit('.').next().unwrap_or(without_ver);
        return if last_seg.is_empty() {
            PklString::from("module")
        } else {
            PklString::from(last_seg)
        };
    }

    let slice = uri.split(['?', '#']).next().unwrap_or(uri);
    let leaf = slice.rsplit('/').next().unwrap_or(slice);
    let decoded = pkl_runtime::packages::zip::percent_decode(leaf);
    let stem = decoded.strip_suffix(".pkl").unwrap_or(&decoded);
    if stem.is_empty() {
        PklString::from("module")
    } else {
        PklString::from(stem)
    }
}

#[cfg(test)]
mod security_surrogate_tests {
    use super::*;

    fn with_lone_surrogate(prefix: &str, suffix: &str) -> PklString {
        let mut units: Vec<u16> = prefix.encode_utf16().collect();
        units.push(0xD800);
        units.extend(suffix.encode_utf16());
        PklString::from_utf16(units)
    }

    #[test]
    fn jar_scheme_and_split_preserve_unpaired_surrogates() {
        let uri = with_lone_surrogate("JAR:file:///allowed/%2e%2e/evil.jar!/entry.txt#", "tail");
        assert!(has_scheme_ignore_ascii_case(&uri, "jar:"));
        assert!(!has_scheme_ignore_ascii_case(&uri, "file:"));
        let (archive, entry) = split_jar_uri_lossless(&uri).expect("jar URI split");
        assert_eq!(archive.as_str(), Some("file:///allowed/%2e%2e/evil.jar"));
        assert!(has_scheme_ignore_ascii_case(&archive, "file:"));
        assert_eq!(entry, with_lone_surrogate("entry.txt#", "tail"));
    }

    #[test]
    fn shared_timer_wheel_watchdog_fires_and_cancels_without_spawning_per_call() {
        let ext = Arc::new(ExternalReaderRegistry::default());

        // 1. Rapid register+cancel loop completes fast without firing.
        let started = Instant::now();
        for _ in 0..500 {
            let cancel = CancelFlag::new();
            let wd = TimeoutWatchdog::start(Some(60_000), cancel.clone(), Arc::clone(&ext));
            assert!(!wd.triggered());
            assert!(!wd.stop());
            assert!(!cancel.is_cancelled());
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "500 watchdog cycles took too long: {:?}",
            started.elapsed()
        );

        // 2. Short deadline fires and cancels the CancelFlag.
        let cancel = CancelFlag::new();
        let wd = TimeoutWatchdog::start(Some(25), cancel.clone(), Arc::clone(&ext));
        std::thread::sleep(Duration::from_millis(80));
        assert!(wd.triggered(), "watchdog should have triggered");
        assert!(cancel.is_cancelled(), "cancel flag should be set");
        assert!(wd.stop());

        // 3. Zero timeout triggers synchronously; None & u64::MAX never fire.
        let cancel_zero = CancelFlag::new();
        let wd_zero = TimeoutWatchdog::start(Some(0), cancel_zero.clone(), Arc::clone(&ext));
        assert!(wd_zero.triggered());
        assert!(cancel_zero.is_cancelled());
        assert!(wd_zero.stop());

        let wd_far = TimeoutWatchdog::start(Some(u64::MAX), CancelFlag::new(), Arc::clone(&ext));
        assert!(!wd_far.stop());
        assert!(!TimeoutWatchdog::none().stop());
    }

    #[test]
    fn shared_timer_wheel_offloads_blocking_cancel_synchronizes_stop_and_recovers_from_panic() {
        use pkl_runtime::external_reader::{
            ExternalReaderError, ExternalReaderMessage, ExternalReaderTransport,
        };
        use std::sync::mpsc;

        struct BlockingCancelTransport {
            started_tx: Mutex<Option<mpsc::Sender<()>>>,
            release_rx: Mutex<Option<mpsc::Receiver<()>>>,
            cancel_finished: Arc<AtomicBool>,
            closed: AtomicBool,
            panic_on_cancel: bool,
        }

        impl ExternalReaderTransport for BlockingCancelTransport {
            fn request(
                &self,
                _message: ExternalReaderMessage,
            ) -> Result<ExternalReaderMessage, ExternalReaderError> {
                Err(ExternalReaderError::Closed)
            }
            fn send_one_way(
                &self,
                _message: ExternalReaderMessage,
            ) -> Result<(), ExternalReaderError> {
                Ok(())
            }
            fn close(&self) {
                self.closed.store(true, Ordering::SeqCst);
            }
            fn is_closed(&self) -> bool {
                self.closed.load(Ordering::SeqCst)
            }
            fn cancel(&self) {
                if self.panic_on_cancel {
                    self.closed.store(true, Ordering::SeqCst);
                    panic!("simulated external reader cancel panic");
                }
                if let Some(tx) = self.started_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.release_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
                self.closed.store(true, Ordering::SeqCst);
                self.cancel_finished.store(true, Ordering::SeqCst);
            }
        }

        let wheel = SharedTimerWheel::spawn_new();

        // 1. Eval #1 has a blocking external reader `cancel_all()`. When it expires:
        //    - Eval #2 on the SAME timer wheel MUST still time out immediately (wheel is not blocked).
        //    - `wd1.stop()` MUST wait until `cancel_all()` finishes so Eval #2's shared registry
        //      cannot be touched after `stop()` returns.
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let cancel_finished = Arc::new(AtomicBool::new(false));
        let transport = Arc::new(BlockingCancelTransport {
            started_tx: Mutex::new(Some(started_tx)),
            release_rx: Mutex::new(Some(release_rx)),
            cancel_finished: Arc::clone(&cancel_finished),
            closed: AtomicBool::new(false),
            panic_on_cancel: false,
        });
        let mut reg1 = ExternalReaderRegistry::new(1);
        reg1.register_module_reader_with(
            "slowext",
            ExternalReaderConfig::new("slowext", Vec::new(), None),
            |_| transport.clone(),
        );
        let ext1 = Arc::new(reg1);
        let cancel1 = CancelFlag::new();
        let wd1 = TimeoutWatchdog::start_on(Arc::clone(&wheel), Some(15), cancel1.clone(), ext1);

        // Wait until the reaper thread enters `cancel()`.
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("reaper thread should enter external reader cancel()");
        assert!(wd1.triggered());
        assert!(cancel1.is_cancelled());
        assert!(!cancel_finished.load(Ordering::SeqCst));

        // While Eval #1's reaper is STILL blocked in `cancel()`, Eval #2 on the same wheel fires!
        let ext_empty = Arc::new(ExternalReaderRegistry::default());
        let cancel2 = CancelFlag::new();
        let wd2 = TimeoutWatchdog::start_on(
            Arc::clone(&wheel),
            Some(20),
            cancel2.clone(),
            Arc::clone(&ext_empty),
        );
        let wait_start = Instant::now();
        while !wd2.triggered() && wait_start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            wd2.triggered() && cancel2.is_cancelled(),
            "second watchdog on same wheel must not be stalled by first watchdog's blocking cancel_all()"
        );
        assert!(wd2.stop());

        // Calling `wd1.stop()` MUST block until `cancel_all()` finishes.
        let (stop_done_tx, stop_done_rx) = mpsc::channel();
        let stop_handle = std::thread::spawn(move || {
            let triggered = wd1.stop();
            let _ = stop_done_tx.send(triggered);
        });
        assert!(
            stop_done_rx
                .recv_timeout(Duration::from_millis(40))
                .is_err(),
            "wd1.stop() must wait while external_readers.cancel_all() is still in flight"
        );
        assert!(!cancel_finished.load(Ordering::SeqCst));
        release_tx.send(()).unwrap();
        let wd1_triggered = stop_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("wd1.stop() should complete once cancel_all() finishes");
        assert!(wd1_triggered);
        assert!(cancel_finished.load(Ordering::SeqCst));
        stop_handle.join().unwrap();

        // 2. A panicking external reader `cancel()` does not deadlock `stop()` or kill the wheel.
        let panic_transport = Arc::new(BlockingCancelTransport {
            started_tx: Mutex::new(None),
            release_rx: Mutex::new(None),
            cancel_finished: Arc::new(AtomicBool::new(false)),
            closed: AtomicBool::new(false),
            panic_on_cancel: true,
        });
        let mut reg_panic = ExternalReaderRegistry::new(2);
        reg_panic.register_module_reader_with(
            "panicext",
            ExternalReaderConfig::new("panicext", Vec::new(), None),
            |_| panic_transport.clone(),
        );
        let cancel_p = CancelFlag::new();
        let wd_p = TimeoutWatchdog::start_on(
            Arc::clone(&wheel),
            Some(15),
            cancel_p.clone(),
            Arc::new(reg_panic),
        );
        let wait_p = Instant::now();
        while !wd_p.triggered() && wait_p.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(wd_p.stop(), "stop() must not deadlock after cancel() panic");

        // Subsequent watchdog on the same wheel still fires cleanly.
        let cancel_after = CancelFlag::new();
        let wd_after = TimeoutWatchdog::start_on(
            Arc::clone(&wheel),
            Some(15),
            cancel_after.clone(),
            ext_empty,
        );
        let wait_after = Instant::now();
        while !wd_after.triggered() && wait_after.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(wd_after.triggered() && cancel_after.is_cancelled());
        assert!(wd_after.stop());

        // 3. Deterministic post-stop race check: if `stop()` wins after `wheel.lock` releases
        //    but before `fire_expired()` runs, `fire_expired()` must NOT touch `timed_out`,
        //    `cancel_flag`, or `external_readers.cancel_all()` (protecting Eval #2 on reuse).
        let post_stop_cancelled = Arc::new(AtomicBool::new(false));
        let post_stop_transport = Arc::new(BlockingCancelTransport {
            started_tx: Mutex::new(None),
            release_rx: Mutex::new(None),
            cancel_finished: Arc::clone(&post_stop_cancelled),
            closed: AtomicBool::new(false),
            panic_on_cancel: false,
        });
        let mut reg_race = ExternalReaderRegistry::new(3);
        reg_race.register_module_reader_with(
            "raceext",
            ExternalReaderConfig::new("raceext", Vec::new(), None),
            |_| post_stop_transport.clone(),
        );
        let ext_race = Arc::new(reg_race);
        let gate_race = Arc::new(WatchdogGate::new());
        let timed_out_race = Arc::new(AtomicBool::new(false));
        let cancel_race = CancelFlag::new();
        gate_race.stop_and_wait();
        SharedTimerWheel::fire_expired(WatchdogEntry {
            deadline: Instant::now(),
            token: 999,
            timed_out: Arc::clone(&timed_out_race),
            cancel_flag: cancel_race.clone(),
            external_readers: Arc::clone(&ext_race),
            gate: Arc::clone(&gate_race),
        });
        assert!(!timed_out_race.load(Ordering::SeqCst));
        assert!(!cancel_race.is_cancelled());
        assert!(!post_stop_cancelled.load(Ordering::SeqCst));
        assert!(!post_stop_transport.is_closed());
        drop(ext_race);
    }

    #[test]
    fn per_scheme_pure_standard_host_respects_custom_readers() {
        struct SchemeReader {
            scheme: &'static str,
            hierarchical: bool,
            fragment_paths: bool,
        }
        impl SchemeReader {
            fn new(scheme: &'static str, hierarchical: bool, fragment_paths: bool) -> Self {
                Self {
                    scheme,
                    hierarchical,
                    fragment_paths,
                }
            }
        }
        impl CustomModuleReader for SchemeReader {
            fn matches_uri(&self, uri: &PklString) -> bool {
                uri.starts_with(&format!("{}:", self.scheme))
            }
            fn is_hierarchical(&self, _uri: &PklString) -> bool {
                self.hierarchical
            }
            fn has_fragment_paths(&self, _uri: &PklString) -> bool {
                self.fragment_paths
            }
            fn exclusive_hierarchical_custom_scheme(&self) -> Option<&str> {
                self.hierarchical.then_some(self.scheme)
            }
            fn resolve_module(
                &self,
                uri: &PklString,
            ) -> Result<(ResolvedModule, ModuleSource), ModuleHostError> {
                Ok((
                    ResolvedModule {
                        original_uri: uri.clone(),
                        resolved_uri: uri.clone(),
                        source_uri: uri.clone(),
                    },
                    ModuleSource {
                        text: SourceText::from("x = 1\n"),
                        inferred_name: PklString::default(),
                    },
                ))
            }
        }
        struct OpaquePredicateReader;
        impl CustomModuleReader for OpaquePredicateReader {
            fn matches_uri(&self, _uri: &PklString) -> bool {
                false
            }
            fn is_hierarchical(&self, _uri: &PklString) -> bool {
                true
            }
            fn resolve_module(
                &self,
                _uri: &PklString,
            ) -> Result<(ResolvedModule, ModuleSource), ModuleHostError> {
                Err(ModuleHostError::NoLoader)
            }
        }

        // Default host -> pure standard enabled
        let host_default = NativeHost::new(NativeHostConfig::default()).unwrap();
        assert!(host_default.can_use_pure_standard_host());

        // Custom hierarchical `memory:` reader (no fragment paths) -> pure standard STILL enabled
        let host_mem = NativeHost::with_extensions(
            NativeHostConfig::default(),
            NativeHostExtensions::default()
                .with_custom_module_reader(Arc::new(SchemeReader::new("memory", true, false))),
        )
        .unwrap();
        assert!(host_mem.can_use_pure_standard_host());

        // Custom reader claiming built-in or malformed RFC 3986 schemes -> MUST be disabled
        for rejected_scheme in [
            "file",
            "FILE",
            "file:",
            "pkl",
            "pkl:",
            "pkl: ",
            "package",
            "",
            "1bad",
            "bad scheme",
            "bad/scheme",
        ] {
            let host_rejected = NativeHost::with_extensions(
                NativeHostConfig::default(),
                NativeHostExtensions::default().with_custom_module_reader(Arc::new(
                    SchemeReader::new(rejected_scheme, true, false),
                )),
            )
            .unwrap();
            assert!(
                !host_rejected.can_use_pure_standard_host(),
                "expected scheme `{rejected_scheme:?}` to disable pure_standard_host"
            );
        }

        // Custom hierarchical reader with `has_fragment_paths() == true` -> MUST be disabled
        let host_frag =
            NativeHost::with_extensions(
                NativeHostConfig::default(),
                NativeHostExtensions::default().with_custom_module_reader(Arc::new(
                    SchemeReader::new("custompkg", true, true),
                )),
            )
            .unwrap();
        assert!(!host_frag.can_use_pure_standard_host());

        // Arbitrary predicate reader returning `None` (could intercept virtual `file://` URIs) -> disabled
        let host_arb = NativeHost::with_extensions(
            NativeHostConfig::default(),
            NativeHostExtensions::default()
                .with_custom_module_reader(Arc::new(OpaquePredicateReader)),
        )
        .unwrap();
        assert!(!host_arb.can_use_pure_standard_host());
    }

    #[cfg(unix)]
    #[test]
    fn project_dependency_resolution_canonicalizes_aliased_file_base_uri() {
        use pkl_runtime::packages::PackageUri;
        use pkl_runtime::packages::project::{
            DeclaredDependenciesTree, ProjectDependenciesManager, ProjectDeps,
        };

        let base = std::env::temp_dir().join(format!(
            "pkl-driver-alias-proj-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let real_root = base.join("real");
        let app_dir = real_root.join("app");
        let dep_dir = real_root.join("dep_a");
        let outside_dir = base.join("outside");
        let alias_root = base.join("alias");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(dep_dir.join("mods")).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(dep_dir.join("mods").join("one.pkl"), "x = 1\n").unwrap();
        std::fs::write(app_dir.join("glob.pkl"), "import* \"@a/mods/*.pkl\"\n").unwrap();
        std::fs::write(outside_dir.join("out.pkl"), "import* \"@a/mods/*.pkl\"\n").unwrap();
        std::os::unix::fs::symlink(&real_root, &alias_root).unwrap();

        let canon_app = std::fs::canonicalize(&app_dir).unwrap();
        let project_file_uri =
            crate::fs::path_to_file_uri(&canon_app.join("PklProject")).to_java_utf8();
        let local_deps = vec![(
            "a".to_string(),
            DeclaredDependenciesTree {
                package_uri: Some(PackageUri::parse("package://example.com/a@1.0.0").unwrap()),
                project_file_uri: crate::fs::path_to_file_uri(
                    &std::fs::canonicalize(&dep_dir).unwrap().join("PklProject"),
                )
                .to_java_utf8(),
                remote_dependencies: Vec::new(),
                local_dependencies: Vec::new(),
            },
        )];
        let declared = DeclaredDependenciesTree {
            package_uri: None,
            project_file_uri: project_file_uri.clone(),
            remote_dependencies: Vec::new(),
            local_dependencies: local_deps,
        };
        let deps = ProjectDeps::parse(
            r#"{"schemaVersion":1,"resolvedDependencies":{"package://example.com/a@1":{"type":"local","uri":"projectpackage://example.com/a@1.0.0","path":"../dep_a"}}}"#,
            &format!("{project_file_uri}.deps.json"),
        )
        .unwrap();
        let mgr = ProjectDependenciesManager::with_deps(declared, canon_app, deps).unwrap();

        let host = NativeHost::new(NativeHostConfig {
            project_dependencies: Some(mgr),
            ..Default::default()
        })
        .unwrap();

        // Aliased path inside project (mirrors Windows 8.3 `RUNNER~1` or macOS `/var` alias)
        let aliased_uri = crate::fs::path_to_file_uri(&alias_root.join("app").join("glob.pkl"));
        let graph = host
            .analyze_import_graph(vec![aliased_uri.clone()])
            .expect("aliased file URI inside canonicalized project dir must resolve @dep globs");
        let node = graph
            .nodes
            .iter()
            .find(|n| n.uri == aliased_uri)
            .expect("aliased root node present");
        assert_eq!(
            node.imports,
            vec![PklString::from(
                "projectpackage://example.com/a@1.0.0#/mods/one.pkl"
            )]
        );

        // File outside project must still fail confinement even via canonicalization
        let outside_uri = crate::fs::path_to_file_uri(&outside_dir.join("out.pkl"));
        let err = host
            .analyze_import_graph(vec![outside_uri])
            .expect_err("file outside project must not resolve project dependencies");
        assert!(
            format!("{err:?}")
                .contains("Cannot resolve dependency because there is no project found."),
            "unexpected error: {err:?}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
