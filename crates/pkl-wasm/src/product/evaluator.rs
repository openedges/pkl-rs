//! Full cooperative async `WasmEvaluator` session backed by `pkl_runtime::evaluation::session::SourceSession`.

use super::{
    decode::decoded_value_to_js,
    host_core::{
        WasmHostCore, WasmHostOutcome, WasmSuspendRequest, parse_host_config_js,
        parse_module_host_error, parse_path_elements_js, parse_read_failure,
    },
    schema::module_schema_to_js,
    util::{
        StructuredError, bytes_from_js, js_from_bytes, js_string_from_pkl, log_frame_from_js,
        parse_opt_u64_js, parse_u64_from_f64, parse_u64_js, pkl_string_from_js,
        rust_string_from_js, set_prop, source_text_from_js,
    },
};
use js_sys::{Array, Object};
use pkl_runtime::{
    diagnostic::TypeDiagnostic,
    evaluation::{
        EvaluationOptions,
        session::{SourceSession, SourceSessionOptions},
    },
    glob::GlobHostError,
    host::{HostPoll, ReadFailure, format_timeout_message},
    logging::{FrameTransformer, LogDelivery, LoggerFailure},
    modules::{ModuleCompletion, ModuleHostError, ModuleSourceSpec},
    packages::test_runner::format_fact_failure_with_power_assertions,
    schema::{SchemaExtractor, SchemaStep},
    source::SourceMap,
    value::{ErrorKind, PklString, RuntimeError, Value},
};
use wasm_bindgen::prelude::*;

enum ActiveOperation {
    OutputText,
    OutputBytes,
    Expression,
    ExpressionPklBinary,
    Schema {
        extractor: Option<Box<SchemaExtractor>>,
    },
    PowerAssertionProbe {
        probe_expr: String,
        location: String,
        use_color: bool,
    },
}

#[wasm_bindgen(js_name = WasmEvaluator)]
pub struct WasmEvaluator {
    core: WasmHostCore,
    session: SourceSession,
    columnar_buf: pkl_runtime::vm::columnar_value::ColumnarValueBuffer,
    fast_uris: Vec<PklString>,
    fast_exprs: Vec<String>,
    active: Option<ActiveOperation>,
    active_timeout_ms: Option<u64>,
    active_deadline_ms: Option<u64>,
    pending_suspend: Option<WasmSuspendRequest>,
    pending_capability_error: Option<(&'static str, String)>,
    force_suspend_logs: bool,
    closed: bool,
}

#[wasm_bindgen]
impl WasmEvaluator {
    #[wasm_bindgen(constructor)]
    pub fn new(options: JsValue) -> Result<WasmEvaluator, JsValue> {
        let config = parse_host_config_js(&options)?;
        let session_opts = SourceSessionOptions {
            evaluation: EvaluationOptions {
                power_assertions: config.power_assertions,
            },
            trace_mode: config.trace_mode,
            log_delivery: LogDelivery::Host,
            frame_transformer: if config.has_custom_frame_transformer || config.test_mode {
                FrameTransformer::Host
            } else {
                FrameTransformer::Default
            },
            platform_data: config.platform_metadata.is_some(),
        };
        let use_color = config.use_color;
        let platform_metadata = config.platform_metadata.clone();
        let custom_readers_allow_standard_fast_path =
            config.custom_module_readers.iter().all(|r| {
                r.has_hierarchical_uris
                    && !r.has_fragment_paths
                    && !matches!(
                        r.scheme.to_ascii_lowercase().as_str(),
                        "file"
                            | "pkl"
                            | "http"
                            | "https"
                            | "repl"
                            | "package"
                            | "projectpackage"
                            | "modulepath"
                            | "jar"
                    )
            });
        let pure_standard_host = !config.has_custom_security_check_import
            && !config.has_custom_security_check_resolve
            && custom_readers_allow_standard_fast_path;
        let core = WasmHostCore::new(config)?;
        let mut session = SourceSession::module_evaluator(session_opts)
            .with_color(use_color)
            .with_pure_standard_host(pure_standard_host)
            .with_reusable_timeouts(true);
        if let Some(meta) = platform_metadata {
            session.set_platform_metadata(Some(meta));
        }
        Ok(Self {
            core,
            session,
            columnar_buf: pkl_runtime::vm::columnar_value::ColumnarValueBuffer::new(),
            fast_uris: Vec::new(),
            fast_exprs: Vec::new(),
            active: None,
            active_timeout_ms: None,
            active_deadline_ms: None,
            pending_suspend: None,
            pending_capability_error: None,
            force_suspend_logs: false,
            closed: false,
        })
    }

    #[wasm_bindgen(js_name = setCaptureLogs)]
    pub fn set_capture_logs(&mut self, capture: bool) {
        self.force_suspend_logs = capture;
    }

    /// Java's TestRunner reads facts and examples without a synthetic module.
    #[wasm_bindgen(js_name = setSkipSyntheticLocalValidation)]
    pub fn set_skip_synthetic_local_validation(&mut self, skip: bool) {
        self.session.set_skip_synthetic_local_validation(skip);
    }

    #[wasm_bindgen(js_name = isClosed)]
    pub fn is_closed(&self) -> bool {
        self.closed || self.session.is_closed()
    }

    #[wasm_bindgen(js_name = checkResolveModule)]
    pub fn check_resolve_module(&self, uri: JsValue) -> Result<(), JsValue> {
        let pkl_uri = pkl_string_from_js(&uri)?;
        self.core
            .policy
            .check_resolve_module(&pkl_uri)
            .map_err(|err| {
                let msg = match err {
                    ModuleHostError::SecurityManagerException { message } => message
                        .map(|m| m.to_java_utf8())
                        .unwrap_or_else(|| "Module access denied by security manager.".to_string()),
                    other => format!("{other:?}"),
                };
                StructuredError::security(msg).into_js_value()
            })
    }

    #[wasm_bindgen(js_name = startOutputText)]
    pub fn start_output_text(
        &mut self,
        uri: JsValue,
        contents: JsValue,
        now: JsValue,
        timeout_ms: JsValue,
    ) -> Result<(), JsValue> {
        self.begin_call(now, timeout_ms, |this, now_ms, timeout| {
            let spec = build_source_spec(&uri, &contents)?;
            this.session
                .start_evaluation(spec, "output.text", now_ms, timeout)
                .map_err(|err| this.map_runtime_error(err))?;
            this.active = Some(ActiveOperation::OutputText);
            Ok(())
        })
    }

    #[wasm_bindgen(js_name = startOutputBytes)]
    pub fn start_output_bytes(
        &mut self,
        uri: JsValue,
        contents: JsValue,
        now: JsValue,
        timeout_ms: JsValue,
    ) -> Result<(), JsValue> {
        self.begin_call(now, timeout_ms, |this, now_ms, timeout| {
            let spec = build_source_spec(&uri, &contents)?;
            this.session
                .start_evaluation_output_bytes(spec, now_ms, timeout)
                .map_err(|err| this.map_runtime_error(err))?;
            this.active = Some(ActiveOperation::OutputBytes);
            Ok(())
        })
    }

    #[wasm_bindgen(js_name = startExpression)]
    pub fn start_expression(
        &mut self,
        uri: JsValue,
        contents: JsValue,
        expression: JsValue,
        now: JsValue,
        timeout_ms: JsValue,
    ) -> Result<(), JsValue> {
        self.begin_call(now, timeout_ms, |this, now_ms, timeout| {
            let spec = build_source_spec(&uri, &contents)?;
            let expr = source_text_from_js(&expression)?;
            this.session
                .start_evaluation(spec, expr, now_ms, timeout)
                .map_err(|err| this.map_runtime_error(err))?;
            this.active = Some(ActiveOperation::Expression);
            Ok(())
        })
    }

    #[wasm_bindgen(js_name = startExpressionPklBinary)]
    pub fn start_expression_pkl_binary(
        &mut self,
        uri: JsValue,
        contents: JsValue,
        expression: JsValue,
        now: JsValue,
        timeout_ms: JsValue,
    ) -> Result<(), JsValue> {
        self.begin_call(now, timeout_ms, |this, now_ms, timeout| {
            let spec = build_source_spec(&uri, &contents)?;
            let expr = source_text_from_js(&expression)?;
            this.session
                .start_evaluation_pkl_binary(spec, expr, now_ms, timeout)
                .map_err(|err| this.map_runtime_error(err))?;
            this.active = Some(ActiveOperation::ExpressionPklBinary);
            Ok(())
        })
    }

    #[wasm_bindgen(js_name = startSchema)]
    pub fn start_schema(
        &mut self,
        uri: JsValue,
        contents: JsValue,
        now: JsValue,
        timeout_ms: JsValue,
    ) -> Result<(), JsValue> {
        self.begin_call(now, timeout_ms, |this, now_ms, timeout| {
            let spec = build_source_spec(&uri, &contents)?;
            this.session
                .start_load_module(spec, now_ms, timeout)
                .map_err(|err| this.map_runtime_error(err))?;
            this.active = Some(ActiveOperation::Schema { extractor: None });
            Ok(())
        })
    }

    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = startPowerAssertionProbe)]
    pub fn start_power_assertion_probe(
        &mut self,
        uri: JsValue,
        contents: JsValue,
        probe_expr: JsValue,
        location: JsValue,
        use_color: bool,
        now: JsValue,
        timeout_ms: JsValue,
    ) -> Result<(), JsValue> {
        self.begin_call(now, timeout_ms, |this, now_ms, timeout| {
            let spec = build_source_spec(&uri, &contents)?;
            let probe_str = rust_string_from_js(&probe_expr)?;
            let loc_str = rust_string_from_js(&location)?;
            this.session
                .start_evaluation_pkl_binary(spec, probe_str.as_str(), now_ms, timeout)
                .map_err(|err| this.map_runtime_error(err))?;
            this.active = Some(ActiveOperation::PowerAssertionProbe {
                probe_expr: probe_str,
                location: loc_str,
                use_color,
            });
            Ok(())
        })
    }

    pub fn poll(&mut self, now: JsValue, budget: JsValue) -> Result<JsValue, JsValue> {
        let now_ms = parse_u64_js(&now)?;
        let budget_u64 = parse_u64_js(&budget)?;
        let step_budget = usize::try_from(budget_u64)
            .map_err(|_| StructuredError::invalid_argument("budget out of usize range"))?;
        if step_budget == 0 {
            return Err(StructuredError::invalid_argument("budget must be positive").into());
        }

        if let Some(suspend) = self.pending_suspend.take() {
            return suspend.to_js();
        }

        if let Some((cap, msg)) = self.pending_capability_error.take() {
            self.active = None;
            self.core.cancel_pending();
            self.session.abort_active_operation();
            return make_error_event(&StructuredError::capability_unavailable(cap, msg));
        }

        if self.active.is_none() {
            if self.is_closed() {
                return make_error_event(&StructuredError::closed("Evaluator has been closed."));
            }
            return Err(StructuredError::invalid_argument("no active evaluation").into());
        }

        // Drive locally resolvable Host effects in a bounded loop before yielding to JS.
        const MAX_LOCAL_STEPS: usize = 256;
        for _ in 0..MAX_LOCAL_STEPS {
            match self.session.poll(now_ms, step_budget) {
                HostPoll::Yielded => {
                    let obj = Object::new();
                    set_prop(&obj, "kind", JsValue::from_str("yielded"))?;
                    return Ok(obj.into());
                }
                HostPoll::Ready(result) => {
                    return self.handle_ready(result, now_ms);
                }
                HostPoll::Module { token, request } => {
                    let outcome = self.core.handle_module(token.clone(), request);
                    if let Some(event) = self.apply_outcome(&token, outcome, now_ms)? {
                        return Ok(event);
                    }
                }
                HostPoll::Read { token, .. } => {
                    let req = self
                        .session
                        .read_request(&token)
                        .map_err(|err| self.map_runtime_error(err))?;
                    let outcome = self.core.handle_read(token.clone(), &req);
                    if let Some(event) = self.apply_outcome(&token, outcome, now_ms)? {
                        return Ok(event);
                    }
                }
                HostPoll::Glob { token, request } => {
                    let outcome = self.core.handle_glob(token.clone(), request);
                    if let Some(event) = self.apply_outcome(&token, outcome, now_ms)? {
                        return Ok(event);
                    }
                }
                HostPoll::Log { token, event } => {
                    let outcome = self.core.handle_log(
                        token.clone(),
                        event.level,
                        event.message.clone(),
                        event.frame.clone(),
                        self.force_suspend_logs,
                    );
                    if let Some(ev) = self.apply_outcome(&token, outcome, now_ms)? {
                        return Ok(ev);
                    }
                }
                HostPoll::TransformFrame { token, frame } => {
                    let outcome = self
                        .core
                        .handle_transform_frame(token.clone(), (*frame).clone());
                    if let Some(ev) = self.apply_outcome(&token, outcome, now_ms)? {
                        return Ok(ev);
                    }
                }
            }
        }

        let obj = Object::new();
        set_prop(&obj, "kind", JsValue::from_str("yielded"))?;
        Ok(obj.into())
    }

    // -----------------------------------------------------------------------
    // Async Host completion methods
    // -----------------------------------------------------------------------

    #[wasm_bindgen(js_name = completeReadModule)]
    pub fn complete_read_module(
        &mut self,
        token: JsValue,
        resolved_uri: JsValue,
        text: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let resolved = pkl_string_from_js(&resolved_uri)?;
        let source = source_text_from_js(&text)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self
            .core
            .complete_read_module(&tok, Ok((resolved, source)))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = rejectReadModule)]
    pub fn reject_read_module(
        &mut self,
        token: JsValue,
        error_kind: JsValue,
        message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let kind = rust_string_from_js(&error_kind)?;
        let msg = opt_pkl_string(&message)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self
            .core
            .complete_read_module(&tok, Err(parse_module_host_error(&kind, msg)))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = completeModuleHasElement)]
    pub fn complete_module_has_element(
        &mut self,
        token: JsValue,
        exists: bool,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self.core.complete_module_has_element(&tok, Ok(exists))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = rejectModuleHasElement)]
    pub fn reject_module_has_element(
        &mut self,
        token: JsValue,
        error_kind: JsValue,
        message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let kind = rust_string_from_js(&error_kind)?;
        let msg = opt_pkl_string(&message)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self
            .core
            .complete_module_has_element(&tok, Err(parse_module_host_error(&kind, msg)))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = completeReadResource)]
    pub fn complete_read_resource(
        &mut self,
        token: JsValue,
        bytes_or_null: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let now_ms = parse_u64_js(&now)?;
        let data = if bytes_or_null.is_null() || bytes_or_null.is_undefined() {
            None
        } else {
            Some(bytes_from_js(&bytes_or_null)?)
        };
        let outcome = self.core.complete_read_resource(&tok, Ok(data))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = rejectReadResource)]
    pub fn reject_read_resource(
        &mut self,
        token: JsValue,
        error_kind: JsValue,
        message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let kind = rust_string_from_js(&error_kind)?;
        let msg = opt_pkl_string(&message)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self
            .core
            .complete_read_resource(&tok, Err(parse_read_failure(&kind, msg)))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = completeResourceHasElement)]
    pub fn complete_resource_has_element(
        &mut self,
        token: JsValue,
        exists: bool,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self.core.complete_glob_has_element(&tok, Ok(exists))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = rejectResourceHasElement)]
    pub fn reject_resource_has_element(
        &mut self,
        token: JsValue,
        error_kind: JsValue,
        message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let kind = rust_string_from_js(&error_kind)?;
        let msg = opt_pkl_string(&message)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self
            .core
            .complete_glob_has_element(&tok, Err(parse_module_host_error(&kind, msg)))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = completeListElements)]
    pub fn complete_list_elements(
        &mut self,
        token: JsValue,
        elements: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let parsed = parse_path_elements_js(&elements)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self.core.complete_list_elements(&tok, Ok(parsed))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = rejectListElements)]
    pub fn reject_list_elements(
        &mut self,
        token: JsValue,
        error_kind: JsValue,
        message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let kind = rust_string_from_js(&error_kind)?;
        let msg = opt_pkl_string(&message)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self
            .core
            .complete_list_elements(&tok, Err(parse_module_host_error(&kind, msg)))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = completePackageMetadata)]
    pub fn complete_package_metadata(
        &mut self,
        token: JsValue,
        bytes: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let data = bytes_from_js(&bytes)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self.core.complete_package_metadata(&tok, Ok(data))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = rejectPackageMetadata)]
    pub fn reject_package_metadata(
        &mut self,
        token: JsValue,
        error_kind: JsValue,
        message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let kind = rust_string_from_js(&error_kind)?;
        let msg = opt_pkl_string(&message)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self
            .core
            .complete_package_metadata(&tok, Err(parse_module_host_error(&kind, msg)))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = completePackageArchive)]
    pub fn complete_package_archive(
        &mut self,
        token: JsValue,
        bytes: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let data = bytes_from_js(&bytes)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self.core.complete_package_archive(&tok, Ok(data))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = rejectPackageArchive)]
    pub fn reject_package_archive(
        &mut self,
        token: JsValue,
        error_kind: JsValue,
        message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let kind = rust_string_from_js(&error_kind)?;
        let msg = opt_pkl_string(&message)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self
            .core
            .complete_package_archive(&tok, Err(parse_module_host_error(&kind, msg)))?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = completeSecurityCheck)]
    pub fn complete_security_check(
        &mut self,
        token: JsValue,
        error_message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let err_msg = opt_pkl_string(&error_message)?;
        let now_ms = parse_u64_js(&now)?;
        let outcome = self.core.complete_security_check(&tok, err_msg)?;
        self.apply_resumed_outcome(&tok, outcome, now_ms)
    }

    #[wasm_bindgen(js_name = acknowledgeLog)]
    pub fn acknowledge_log(
        &mut self,
        token: JsValue,
        error_message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let err_msg = opt_pkl_string(&error_message)?;
        let now_ms = parse_u64_js(&now)?;
        self.core.take_pending_log(&tok)?;
        let res = match err_msg {
            Some(msg) => Err(LoggerFailure::new(msg)),
            None => Ok(()),
        };
        self.session
            .acknowledge_log(&tok, res, now_ms)
            .map_err(|err| self.map_runtime_error(err).into())
    }

    #[wasm_bindgen(js_name = completeFrameTransform)]
    pub fn complete_frame_transform(
        &mut self,
        token: JsValue,
        frame: JsValue,
        error_message: JsValue,
        now: JsValue,
    ) -> Result<(), JsValue> {
        let tok = rust_string_from_js(&token)?;
        let err_msg = opt_pkl_string(&error_message)?;
        let now_ms = parse_u64_js(&now)?;
        let completion = if let Some(msg) = err_msg {
            Err(LoggerFailure::new(msg))
        } else {
            Ok(log_frame_from_js(&frame)?)
        };
        self.core.take_pending_frame_transform(&tok)?;
        self.session
            .complete_frame_transform(&tok, completion, now_ms)
            .map_err(|err| self.map_runtime_error(err).into())
    }

    // -----------------------------------------------------------------------
    // Lifecycle & cleanup
    // -----------------------------------------------------------------------

    pub fn cancel(&mut self) {
        self.core.cancel_pending();
        self.pending_suspend = None;
        self.pending_capability_error = None;
        self.active = None;
        self.active_deadline_ms = None;
        self.session.abort_active_operation();
    }

    pub fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            self.core.close();
            self.columnar_buf.clear_and_release();
            self.fast_uris.clear();
            self.fast_exprs.clear();
            self.pending_suspend = None;
            self.pending_capability_error = None;
            self.active = None;
            self.active_deadline_ms = None;
            self.session.close();
        }
    }

    #[wasm_bindgen(js_name = registerFastUri)]
    pub fn register_fast_uri(&mut self, uri: &str) -> u32 {
        if self.closed || self.fast_uris.len() >= 64 || uri == "repl:text" {
            return u32::MAX;
        }
        let id = self.fast_uris.len() as u32;
        self.fast_uris.push(PklString::from(uri));
        id
    }

    #[wasm_bindgen(js_name = registerFastExpr)]
    pub fn register_fast_expr(&mut self, expr: &str) -> u32 {
        if self.closed || self.fast_exprs.len() >= 64 {
            return u32::MAX;
        }
        let id = self.fast_exprs.len() as u32;
        self.fast_exprs.push(expr.to_string());
        id
    }

    #[wasm_bindgen(js_name = tryEvaluateOutputTextFastById)]
    pub fn try_evaluate_output_text_fast_by_id(
        &mut self,
        uri_id: u32,
        has_contents: bool,
        now_f64: f64,
    ) -> Result<JsValue, JsValue> {
        self.try_eval_warm_text_by_id(uri_id, has_contents, None, now_f64)
    }

    #[wasm_bindgen(js_name = tryEvaluateExpressionFastById)]
    pub fn try_evaluate_expression_fast_by_id(
        &mut self,
        uri_id: u32,
        has_contents: bool,
        expr_id: u32,
        now_f64: f64,
    ) -> Result<JsValue, JsValue> {
        self.try_eval_warm_text_by_id(uri_id, has_contents, Some(expr_id), now_f64)
    }

    #[wasm_bindgen(js_name = tryEvaluateExpressionColumnarFastById)]
    pub fn try_evaluate_expression_columnar_fast_by_id(
        &mut self,
        uri_id: u32,
        has_contents: bool,
        expr_tag: u8,
        expr_id: u32,
    ) -> usize {
        if self.closed
            || self.active.is_some()
            || self.pending_suspend.is_some()
            || self.pending_capability_error.is_some()
            || self.force_suspend_logs
        {
            return 0;
        }
        let Some(uri_pkl) = self.fast_uris.get(uri_id as usize) else {
            return 0;
        };
        if has_contents && uri_pkl.as_str() == Some("repl:text") {
            return 0;
        }
        let expression = match expr_tag {
            0 => "module",
            1 => "output.value",
            2 => match self.fast_exprs.get(expr_id as usize) {
                Some(s) => s.as_str(),
                None => return 0,
            },
            _ => return 0,
        };
        if self.session.try_pack_warm_expression_columnar(
            uri_pkl,
            expression,
            &mut self.columnar_buf,
        ) {
            self.columnar_buf.byte_len()
        } else {
            0
        }
    }

    #[wasm_bindgen(js_name = tryEvaluateExpressionColumnarFast)]
    pub fn try_evaluate_expression_columnar_fast(
        &mut self,
        uri: &str,
        has_contents: bool,
        expression: &str,
    ) -> u32 {
        if self.closed
            || self.active.is_some()
            || self.pending_suspend.is_some()
            || self.pending_capability_error.is_some()
            || self.force_suspend_logs
            || (has_contents && uri == "repl:text")
        {
            return 0;
        }
        let uri_pkl = PklString::from(uri);
        if self.session.try_pack_warm_expression_columnar(
            &uri_pkl,
            expression,
            &mut self.columnar_buf,
        ) {
            1
        } else {
            0
        }
    }

    #[wasm_bindgen(js_name = fastColumnarPtr)]
    pub fn fast_columnar_ptr(&self) -> usize {
        self.columnar_buf.as_ptr_usize()
    }

    #[wasm_bindgen(js_name = fastColumnarLen)]
    pub fn fast_columnar_len(&self) -> usize {
        self.columnar_buf.byte_len()
    }

    #[wasm_bindgen(js_name = releaseOversizedColumnar)]
    pub fn release_oversized_columnar(&mut self) {
        self.columnar_buf.shrink_if_oversized();
    }

    #[wasm_bindgen(js_name = drainCancelledOperations)]
    pub fn drain_cancelled_operations(&mut self) -> Array {
        let mut all = self.core.drain_cancelled_tokens();
        for tok in self
            .session
            .drain_cancelled_reads()
            .into_iter()
            .chain(self.session.drain_cancelled_modules())
            .chain(self.session.drain_cancelled_globs())
        {
            if !all.contains(&tok) {
                all.push(tok);
            }
        }
        let arr = Array::new();
        for tok in all {
            arr.push(&JsValue::from_str(&tok));
        }
        arr
    }

    pub fn collect(&mut self) -> u32 {
        self.session.collect(&[]).slots as u32
    }
}

impl WasmEvaluator {
    /// Zero-overhead warm evaluation fast path for cached `output.text` / expression queries.
    /// Returns:
    /// - JS `string` directly on immediate synchronous completion (`HostPoll::Ready(Ok)`),
    /// - `undefined` on cold/uncached miss so JS falls back to the full async path,
    /// - `false` if evaluation started and yielded or suspended on async Host I/O (with
    ///   `self.active` and optional `self.pending_suspend` armed for `driveWasmSession`),
    /// - `{ kind: "error", ... }` on immediate runtime/security/capability error.
    fn try_eval_warm_text_by_id(
        &mut self,
        uri_id: u32,
        has_contents: bool,
        expr_id: Option<u32>,
        now_f64: f64,
    ) -> Result<JsValue, JsValue> {
        if self.closed
            || self.active.is_some()
            || self.pending_suspend.is_some()
            || self.pending_capability_error.is_some()
            || self.force_suspend_logs
        {
            return Ok(JsValue::UNDEFINED);
        }
        let Ok(now_ms) = parse_u64_from_f64(now_f64) else {
            return Ok(JsValue::UNDEFINED);
        };
        let Some(uri_str) = self
            .fast_uris
            .get(uri_id as usize)
            .and_then(PklString::as_str)
        else {
            return Ok(JsValue::UNDEFINED);
        };
        if has_contents && uri_str == "repl:text" {
            return Ok(JsValue::UNDEFINED);
        }
        let expr_str = match expr_id {
            None => "output.text",
            Some(id) => match self.fast_exprs.get(id as usize) {
                Some(s) => s.as_str(),
                None => return Ok(JsValue::UNDEFINED),
            },
        };
        self.core.reset_call_flags();
        self.core.staged_sources.clear();
        self.active_timeout_ms = None;
        self.active_deadline_ms = None;
        match self
            .session
            .try_start_warm_evaluation_str(uri_str, expr_str, now_ms, None)
        {
            Ok(false) => return Ok(JsValue::UNDEFINED),
            Err(err) => return make_error_event(&self.map_runtime_error(err)),
            Ok(true) => {}
        }

        let is_output_text = expr_id.is_none();
        let res = self.drive_warm_text_fast_loop(now_ms, is_output_text);
        if res.is_err() {
            // Never leave an active SourceSession operation stranded when an internal error
            // interrupts the synchronous fast-poll loop (prevents persistent ErrorKind::Busy).
            self.active = None;
            self.pending_suspend = None;
            self.pending_capability_error = None;
            self.core.cancel_pending();
            self.session.abort_active_operation();
        }
        res
    }

    fn drive_warm_text_fast_loop(
        &mut self,
        now_ms: u64,
        is_output_text: bool,
    ) -> Result<JsValue, JsValue> {
        let make_op = || {
            if is_output_text {
                ActiveOperation::OutputText
            } else {
                ActiveOperation::Expression
            }
        };
        const MAX_LOCAL_STEPS: usize = 256;
        const FAST_STEP_BUDGET: usize = 65_536;
        for _ in 0..MAX_LOCAL_STEPS {
            match self.session.poll(now_ms, FAST_STEP_BUDGET) {
                HostPoll::Ready(result) => {
                    if let Some((cap, msg)) = self.pending_capability_error.take() {
                        self.core.cancel_pending();
                        self.session.abort_active_operation();
                        return make_error_event(&StructuredError::capability_unavailable(
                            cap, msg,
                        ));
                    }
                    return match result {
                        Ok(val) => match SourceSession::result_string(val) {
                            Ok(text) => Ok(js_string_from_pkl(&text).into()),
                            Err(err) => make_error_event(&self.map_runtime_error(err)),
                        },
                        Err(err) => make_error_event(&self.map_runtime_error(err)),
                    };
                }
                HostPoll::Yielded => {
                    self.active = Some(make_op());
                    return Ok(JsValue::from_bool(false));
                }
                HostPoll::Module { token, request } => {
                    let outcome = self.core.handle_module(token.clone(), request);
                    if let Some(ev) =
                        self.apply_fast_outcome(&token, outcome, now_ms, is_output_text)?
                    {
                        return Ok(ev);
                    }
                }
                HostPoll::Read { token, .. } => {
                    let req = self
                        .session
                        .read_request(&token)
                        .map_err(|err| self.map_runtime_error(err))?;
                    let outcome = self.core.handle_read(token.clone(), &req);
                    if let Some(ev) =
                        self.apply_fast_outcome(&token, outcome, now_ms, is_output_text)?
                    {
                        return Ok(ev);
                    }
                }
                HostPoll::Glob { token, request } => {
                    let outcome = self.core.handle_glob(token.clone(), request);
                    if let Some(ev) =
                        self.apply_fast_outcome(&token, outcome, now_ms, is_output_text)?
                    {
                        return Ok(ev);
                    }
                }
                HostPoll::Log { token, event } => {
                    let outcome = self.core.handle_log(
                        token.clone(),
                        event.level,
                        event.message.clone(),
                        event.frame.clone(),
                        self.force_suspend_logs,
                    );
                    if let Some(ev) =
                        self.apply_fast_outcome(&token, outcome, now_ms, is_output_text)?
                    {
                        return Ok(ev);
                    }
                }
                HostPoll::TransformFrame { token, frame } => {
                    let outcome = self
                        .core
                        .handle_transform_frame(token.clone(), (*frame).clone());
                    if let Some(ev) =
                        self.apply_fast_outcome(&token, outcome, now_ms, is_output_text)?
                    {
                        return Ok(ev);
                    }
                }
            }
        }

        self.active = Some(make_op());
        Ok(JsValue::from_bool(false))
    }

    fn apply_fast_outcome(
        &mut self,
        token: &str,
        outcome: WasmHostOutcome,
        now_ms: u64,
        is_output_text: bool,
    ) -> Result<Option<JsValue>, JsValue> {
        match outcome {
            WasmHostOutcome::CompleteModule(comp) => {
                self.session
                    .complete_module(token, comp, now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::CompleteRead(res) => {
                self.session
                    .complete_read(token, res, now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::CompleteGlob(comp) => {
                self.session
                    .complete_glob(token, comp, now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::AckLog => {
                self.session
                    .acknowledge_log(token, Ok(()), now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::CompleteFrame(frame) => {
                self.session
                    .complete_frame_transform(token, Ok(frame), now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::Suspend(req) => {
                self.active = Some(if is_output_text {
                    ActiveOperation::OutputText
                } else {
                    ActiveOperation::Expression
                });
                self.pending_suspend = Some(req);
                Ok(Some(JsValue::from_bool(false)))
            }
            WasmHostOutcome::CapabilityUnavailable {
                capability,
                message,
            } => {
                self.inject_capability_unwind(token, capability, message, now_ms);
                self.active = None;
                self.core.cancel_pending();
                self.session.abort_active_operation();
                let (cap, msg) = self
                    .pending_capability_error
                    .take()
                    .expect("pending capability error");
                Ok(Some(make_error_event(
                    &StructuredError::capability_unavailable(cap, msg),
                )?))
            }
        }
    }

    fn begin_call(
        &mut self,
        now: JsValue,
        timeout_ms: JsValue,
        f: impl FnOnce(&mut Self, u64, Option<u64>) -> Result<(), StructuredError>,
    ) -> Result<(), JsValue> {
        if self.is_closed() {
            return Err(StructuredError::closed("Evaluator has been closed.").into());
        }
        if self.active.is_some() {
            return Err(StructuredError::invalid_argument(
                "Evaluator already has an active evaluation in progress.",
            )
            .into());
        }
        let now_ms = parse_u64_js(&now)?;
        let timeout = parse_opt_u64_js(&timeout_ms)?;
        self.core.reset_call_flags();
        self.core.staged_sources.clear();
        self.active_timeout_ms = timeout;
        self.active_deadline_ms = timeout.map(|ms| now_ms.saturating_add(ms));
        self.pending_suspend = None;
        self.pending_capability_error = None;
        f(self, now_ms, timeout).map_err(Into::into)
    }

    fn map_runtime_error(&self, err: RuntimeError) -> StructuredError {
        match err.kind {
            ErrorKind::Timeout => StructuredError::timeout(format_timeout_message(
                self.active_timeout_ms.unwrap_or(0),
            )),
            ErrorKind::Closed => StructuredError::closed("Evaluator has been closed."),
            ErrorKind::Cancelled => StructuredError::cancelled("Evaluation was cancelled."),
            _ => {
                let is_security = err.is_security_error() || self.core.saw_security_denial;
                let rendered = self.session.format_error_text(err);
                if is_security {
                    StructuredError::security(rendered)
                } else {
                    StructuredError::evaluation(rendered)
                }
            }
        }
    }

    fn apply_outcome(
        &mut self,
        token: &str,
        outcome: WasmHostOutcome,
        now_ms: u64,
    ) -> Result<Option<JsValue>, JsValue> {
        match outcome {
            WasmHostOutcome::CompleteModule(comp) => {
                self.session
                    .complete_module(token, comp, now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::CompleteRead(res) => {
                self.session
                    .complete_read(token, res, now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::CompleteGlob(comp) => {
                self.session
                    .complete_glob(token, comp, now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::AckLog => {
                self.session
                    .acknowledge_log(token, Ok(()), now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::CompleteFrame(frame) => {
                self.session
                    .complete_frame_transform(token, Ok(frame), now_ms)
                    .map_err(|err| self.map_runtime_error(err))?;
                Ok(None)
            }
            WasmHostOutcome::Suspend(req) => Ok(Some(req.to_js()?)),
            WasmHostOutcome::CapabilityUnavailable {
                capability,
                message,
            } => {
                self.inject_capability_unwind(token, capability, message, now_ms);
                self.active = None;
                self.core.cancel_pending();
                self.session.abort_active_operation();
                let (cap, msg) = self
                    .pending_capability_error
                    .take()
                    .expect("pending capability error");
                Ok(Some(make_error_event(
                    &StructuredError::capability_unavailable(cap, msg),
                )?))
            }
        }
    }

    fn apply_resumed_outcome(
        &mut self,
        token: &str,
        outcome: WasmHostOutcome,
        now_ms: u64,
    ) -> Result<(), JsValue> {
        match outcome {
            WasmHostOutcome::CompleteModule(comp) => self
                .session
                .complete_module(token, comp, now_ms)
                .map_err(|err| self.map_runtime_error(err).into()),
            WasmHostOutcome::CompleteRead(res) => self
                .session
                .complete_read(token, res, now_ms)
                .map_err(|err| self.map_runtime_error(err).into()),
            WasmHostOutcome::CompleteGlob(comp) => self
                .session
                .complete_glob(token, comp, now_ms)
                .map_err(|err| self.map_runtime_error(err).into()),
            WasmHostOutcome::AckLog => self
                .session
                .acknowledge_log(token, Ok(()), now_ms)
                .map_err(|err| self.map_runtime_error(err).into()),
            WasmHostOutcome::CompleteFrame(frame) => self
                .session
                .complete_frame_transform(token, Ok(frame), now_ms)
                .map_err(|err| self.map_runtime_error(err).into()),
            WasmHostOutcome::Suspend(req) => {
                self.pending_suspend = Some(req);
                Ok(())
            }
            WasmHostOutcome::CapabilityUnavailable {
                capability,
                message,
            } => {
                self.inject_capability_unwind(token, capability, message, now_ms);
                self.active = None;
                self.core.cancel_pending();
                self.session.abort_active_operation();
                Ok(())
            }
        }
    }

    /// Cleanly unwinds the currently active VM operation after a capability-unavailable
    /// rejection without poisoning the `SourceSession` for subsequent valid evaluations.
    fn inject_capability_unwind(
        &mut self,
        token: &str,
        capability: &'static str,
        message: String,
        now_ms: u64,
    ) {
        self.pending_capability_error = Some((capability, message.clone()));
        let msg_pkl: PklString = message.into();
        if let Ok(req) = self.session.module_request(token) {
            let err = ModuleHostError::Unsupported(msg_pkl);
            let comp = match req.kind {
                pkl_runtime::modules::ModuleRequestKind::CheckImport { .. } => {
                    ModuleCompletion::ImportChecked(Err(err))
                }
                pkl_runtime::modules::ModuleRequestKind::SelectKey { .. } => {
                    ModuleCompletion::KeySelected(Err(err))
                }
                pkl_runtime::modules::ModuleRequestKind::QueryCachePolicy { .. } => {
                    ModuleCompletion::CachePolicy(Err(err))
                }
                pkl_runtime::modules::ModuleRequestKind::QueryFragmentPaths { .. } => {
                    ModuleCompletion::FragmentPaths(Err(err))
                }
                pkl_runtime::modules::ModuleRequestKind::ResolveImportUri { .. } => {
                    ModuleCompletion::ImportUri(Err(err))
                }
                pkl_runtime::modules::ModuleRequestKind::Capabilities { .. } => {
                    ModuleCompletion::Capabilities(Err(err))
                }
                pkl_runtime::modules::ModuleRequestKind::HasElement { .. } => {
                    ModuleCompletion::HasElement(Err(err))
                }
                pkl_runtime::modules::ModuleRequestKind::ResolveKey { .. } => {
                    ModuleCompletion::KeyResolved(Err(err))
                }
                pkl_runtime::modules::ModuleRequestKind::Resolve { .. } => {
                    ModuleCompletion::Resolved(Err(err))
                }
                pkl_runtime::modules::ModuleRequestKind::LoadSource { .. } => {
                    ModuleCompletion::Source(Err(err))
                }
            };
            let _ = self.session.complete_module(token, comp, now_ms);
        } else if self.session.read_request(token).is_ok() {
            let _ = self.session.complete_read(
                token,
                Err(ReadFailure::EvalError {
                    message: msg_pkl,
                    hint: None,
                }),
                now_ms,
            );
        } else if let Ok(req) = self.session.glob_request(token) {
            let err = GlobHostError::Failure(ModuleHostError::Unsupported(msg_pkl));
            let comp = pkl_runtime::glob::failure_completion(&req, err);
            let _ = self.session.complete_glob(token, comp, now_ms);
        }
    }

    fn handle_ready(
        &mut self,
        result: Result<Value, RuntimeError>,
        now_ms: u64,
    ) -> Result<JsValue, JsValue> {
        if let Some((cap, msg)) = self.pending_capability_error.take() {
            self.active = None;
            self.core.cancel_pending();
            self.session.abort_active_operation();
            return make_error_event(&StructuredError::capability_unavailable(cap, msg));
        }

        let Some(op) = self.active.take() else {
            return Err(StructuredError::invalid_argument("missing active operation").into());
        };

        match op {
            ActiveOperation::OutputText | ActiveOperation::Expression => match result {
                Ok(val) => match SourceSession::result_string(val) {
                    Ok(text) => make_ready_event("string", js_string_from_pkl(&text).into()),
                    Err(err) => make_error_event(&self.map_runtime_error(err)),
                },
                Err(err) => make_error_event(&self.map_runtime_error(err)),
            },
            ActiveOperation::OutputBytes | ActiveOperation::ExpressionPklBinary => match result {
                Ok(val) => match SourceSession::result_bytes(val) {
                    Ok(bytes) => make_ready_event("bytes", js_from_bytes(&bytes).into()),
                    Err(err) => make_error_event(&self.map_runtime_error(err)),
                },
                Err(err) => make_error_event(&self.map_runtime_error(err)),
            },
            ActiveOperation::Schema { extractor } => {
                let value = match result {
                    Ok(v) => v,
                    Err(err) => return make_error_event(&self.map_runtime_error(err)),
                };
                let (mut ext, last_result) = match extractor {
                    None => match SchemaExtractor::new(value) {
                        Ok(ext) => (Box::new(ext), None),
                        Err(err) => return make_error_event(&self.map_runtime_error(err)),
                    },
                    Some(ext) => (ext, Some(value)),
                };
                let rem_timeout = if let Some(deadline) = self.active_deadline_ms {
                    if now_ms >= deadline {
                        self.active_deadline_ms = None;
                        return make_error_event(&StructuredError::timeout(
                            format_timeout_message(self.active_timeout_ms.unwrap_or(0)),
                        ));
                    }
                    Some(deadline.saturating_sub(now_ms))
                } else {
                    None
                };
                match ext.step(&mut self.session, last_result, now_ms, rem_timeout) {
                    Ok(SchemaStep::RunPending) => {
                        self.active = Some(ActiveOperation::Schema {
                            extractor: Some(ext),
                        });
                        let obj = Object::new();
                        set_prop(&obj, "kind", JsValue::from_str("yielded"))?;
                        Ok(obj.into())
                    }
                    Ok(SchemaStep::Done(schema)) => {
                        self.active_deadline_ms = None;
                        let js = module_schema_to_js(&schema)?;
                        make_ready_event("schema", js)
                    }
                    Err(err) => {
                        self.active_deadline_ms = None;
                        make_error_event(&self.map_runtime_error(err))
                    }
                }
            }
            ActiveOperation::PowerAssertionProbe {
                probe_expr,
                location,
                use_color,
            } => {
                let failure_js = match result {
                    Err(err)
                        if matches!(
                            err.kind,
                            ErrorKind::Timeout | ErrorKind::Cancelled | ErrorKind::Closed
                        ) =>
                    {
                        return make_error_event(&self.map_runtime_error(err));
                    }
                    Err(err) => {
                        if let Some(ref td) = err.type_diagnostic
                            && let Some((body_span, observations)) =
                                extract_constraint_observations(td)
                        {
                            let mut sm = SourceMap::default();
                            let full_probe = format!(
                                "{}{}",
                                pkl_runtime::diagnostic::EXPRESSION_PREAMBLE,
                                probe_expr
                            );
                            let sid = sm.add("repl:text", full_probe.as_str());
                            if let Some(src) = sm.get(sid) {
                                let failure = format_fact_failure_with_power_assertions(
                                    src,
                                    body_span,
                                    observations,
                                    &location,
                                    use_color,
                                );
                                let obj = Object::new();
                                set_prop(&obj, "kind", JsValue::from_str(&failure.kind))?;
                                set_prop(&obj, "message", JsValue::from_str(&failure.message))?;
                                obj.into()
                            } else {
                                JsValue::NULL
                            }
                        } else {
                            JsValue::NULL
                        }
                    }
                    Ok(_) => JsValue::NULL,
                };
                make_ready_event("powerAssertionProbe", failure_js)
            }
        }
    }
}

fn build_source_spec(
    uri: &JsValue,
    contents: &JsValue,
) -> Result<ModuleSourceSpec, StructuredError> {
    let uri_pkl = pkl_string_from_js(uri)?;
    let contents_opt = if contents.is_null() || contents.is_undefined() {
        None
    } else {
        Some(source_text_from_js(contents)?)
    };
    Ok(ModuleSourceSpec {
        uri: uri_pkl,
        contents: contents_opt,
    })
}

fn opt_pkl_string(val: &JsValue) -> Result<Option<PklString>, StructuredError> {
    if val.is_null() || val.is_undefined() {
        Ok(None)
    } else {
        pkl_string_from_js(val).map(Some)
    }
}

fn make_ready_event(value_type: &str, value: JsValue) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    set_prop(&obj, "kind", JsValue::from_str("ready"))?;
    set_prop(&obj, "valueType", JsValue::from_str(value_type))?;
    set_prop(&obj, "value", value)?;
    Ok(obj.into())
}

fn make_error_event(err: &StructuredError) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    set_prop(&obj, "kind", JsValue::from_str("error"))?;
    set_prop(&obj, "errorKind", JsValue::from_str(err.kind))?;
    set_prop(&obj, "message", js_string_from_pkl(&err.message).into())?;
    if let Some(cap) = err.capability {
        set_prop(&obj, "capability", JsValue::from_str(cap))?;
    }
    Ok(obj.into())
}

fn extract_constraint_observations(
    td: &TypeDiagnostic,
) -> Option<(
    pkl_runtime::source::Span,
    &[pkl_runtime::diagnostic::PowerAssertionValue],
)> {
    match td {
        TypeDiagnostic::AtSource { diagnostic, .. } => extract_constraint_observations(diagnostic),
        TypeDiagnostic::Constraint {
            body_span,
            observations: Some(obs),
            ..
        } => Some((*body_span, obs.as_slice())),
        _ => None,
    }
}

// Keep unused import check satisfied when decode module is referenced cleanly
#[allow(dead_code)]
fn _assert_decode_wired(
    val: &pkl_runtime::pkl_binary_decode::DecodedValue,
) -> Result<JsValue, JsValue> {
    decoded_value_to_js(val)
}
