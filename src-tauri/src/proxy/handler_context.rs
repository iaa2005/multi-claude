//! Request context module
//!
//! Provides context management over the request lifecycle and wraps common initialization logic

use crate::app_config::AppType;
use crate::mode::stack::StackTarget;
use crate::provider::Provider;
use crate::proxy::{
    extract_session_id,
    forwarder::RequestForwarder,
    server::ProxyState,
    types::{AppProxyConfig, CopilotOptimizerConfig, OptimizerConfig, RectifierConfig},
    ProxyError,
};
use axum::http::HeaderMap;
use std::time::Instant;

/// Streaming timeout config
#[derive(Debug, Clone, Copy)]
pub struct StreamingTimeoutConfig {
    /// First-byte timeout (seconds), 0 means disabled
    pub first_byte_timeout: u64,
    /// Idle-period timeout (seconds), 0 means disabled
    pub idle_timeout: u64,
}

/// Request context
///
/// Lives through the whole request lifecycle and contains:
/// - timing information
/// - app-level proxy config (per-app)
/// - list of selected providers (used for failover)
/// - request model name
/// - log tag
/// - Session ID (used for log correlation)
pub struct RequestContext {
    /// Request start time
    pub start_time: Instant,
    /// App-level proxy config (per-app, includes retry count and timeout settings)
    pub app_config: AppProxyConfig,
    /// Selected provider (the first of the failover chain)
    pub provider: Provider,
    /// Full provider list (used for failover)
    providers: Vec<Provider>,
    /// "Current provider" at the start of the request (used to decide whether the UI/tray needs
    /// syncing)
    ///
    /// This uses the device-level current provider from local settings.
    /// In proxy mode, if the provider actually used differs from it, a switch is triggered so the
    /// UI stays accurate.
    pub current_provider_id: String,
    /// Model name in the request
    pub request_model: String,
    /// Model name actually sent upstream (the true value after routing takeover / model mapping,
    /// filled in after a successful forward).
    ///
    /// Fallback order for usage attribution: upstream response echo → outbound_model →
    /// request_model.
    /// request_model can't be used directly as the fallback: in the takeover scenario it is the
    /// client alias before mapping.
    pub outbound_model: Option<String>,
    /// Log tag (such as "Claude", "Codex", "Gemini")
    pub tag: &'static str,
    /// App type string (such as "claude", "codex", "gemini")
    pub app_type_str: &'static str,
    /// App type (reserved, currently used through app_type_str)
    #[allow(dead_code)]
    pub app_type: AppType,
    /// Session ID (extracted from the client request or newly generated)
    pub session_id: String,
    /// Whether the Session ID was provided by the client. A generated UUID can't be used as the
    /// upstream cache key, otherwise every request would change the key.
    pub session_client_provided: bool,
    /// Rectifier config
    pub rectifier_config: RectifierConfig,
    /// Optimizer config
    pub optimizer_config: OptimizerConfig,
    /// Copilot optimizer config
    pub copilot_optimizer_config: CopilotOptimizerConfig,
    /// Stack model request (`mode::stack`): goes straight to that one provider in the Stack,
    /// neither reading nor writing any routing state.
    pub is_stack: bool,
}

impl RequestContext {
    /// Create the request context
    ///
    /// # Arguments
    /// * `state` - proxy server state
    /// * `body` - request body JSON
    /// * `headers` - request headers (used to extract the Session ID)
    /// * `app_type` - app type
    /// * `tag` - log tag
    /// * `app_type_str` - app type string
    /// * `stack` - target of a Stack model (the `model` in the request body has already been
    ///   replaced with the upstream name)
    ///
    /// # Errors
    /// Returns `ProxyError` if provider selection fails
    pub async fn new(
        state: &ProxyState,
        body: &serde_json::Value,
        headers: &HeaderMap,
        app_type: AppType,
        tag: &'static str,
        app_type_str: &'static str,
        stack: Option<StackTarget>,
    ) -> Result<Self, ProxyError> {
        let start_time = Instant::now();

        // Read the app-level proxy config (per-app) from the database
        let mut app_config = state
            .db
            .get_proxy_config_for_app(app_type_str)
            .await
            .map_err(|e| ProxyError::DatabaseError(e.to_string()))?;

        // Read the rectifier config from the database
        let rectifier_config = state.db.get_rectifier_config().unwrap_or_default();
        let optimizer_config = state.db.get_optimizer_config().unwrap_or_default();
        let copilot_optimizer_config = state.db.get_copilot_optimizer_config().unwrap_or_default();

        // Extract the Session ID
        let session_result = extract_session_id(headers, body, app_type_str);
        let session_id = session_result.session_id.clone();

        log::debug!(
            "[{}] Session ID: {} (from {:?}, client_provided: {})",
            tag,
            session_id,
            session_result.source,
            session_result.client_provided
        );

        let is_stack = stack.is_some();
        let (provider, providers, current_provider_id, request_model) = match stack {
            Some(target) => {
                // Stack model: send only to that one provider in the Stack, without reading proxy
                // routing or choosing a provider through the circuit breaker. Handled as "single
                // provider, no failover": swap in an effective copy from which both the
                // forwarding and response reading stages take it, and timeouts and retries are
                // turned off along with it (see `create_forwarder`).
                app_config.auto_failover_enabled = false;
                log::debug!(
                    "[{}] Stacked model {} → provider {}, upstream model {}, session: {}",
                    tag,
                    target.original_model,
                    target.provider.name,
                    target.upstream_model,
                    session_id
                );
                (
                    target.provider.clone(),
                    vec![target.provider.clone()],
                    target.provider.id,
                    target.original_model,
                )
            }
            None => {
                let current_provider = crate::mode::current::provider_in_use(&state.db, &app_type)
                    .ok()
                    .flatten();
                let current_provider_id = current_provider
                    .as_ref()
                    .map(|provider| provider.id.clone())
                    .unwrap_or_default();

                // Extract the model name from the request body
                let request_model = body
                    .get("model")
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown")
                    .to_string();

                // Stack mode does no failover: send only to the default provider and, as when
                // failover is off, skip choosing a provider through the circuit breaker; the
                // queue is kept and restored on returning to routing mode. When failover is
                // already off the mode needn't be read.
                let stack_mode = app_config.auto_failover_enabled
                    && crate::mode::stack::stack_mode_now(&app_type);
                let providers = if stack_mode {
                    app_config.auto_failover_enabled = false;
                    vec![current_provider.ok_or(ProxyError::NoProvidersConfigured)?]
                } else {
                    // Use the shared ProviderRouter to select providers (circuit breaker state
                    // persists across requests).
                    // Note: call it only once here and pass the result to the forwarder, to avoid
                    // consuming HalfOpen slots twice
                    state
                        .provider_router
                        .select_providers_with_current(app_type_str, current_provider)
                        .await
                        .map_err(|e| match e {
                            crate::error::AppError::AllProvidersCircuitOpen => {
                                ProxyError::AllProvidersCircuitOpen
                            }
                            crate::error::AppError::NoProvidersConfigured => {
                                ProxyError::NoProvidersConfigured
                            }
                            _ => ProxyError::DatabaseError(e.to_string()),
                        })?
                };

                let provider = providers
                    .first()
                    .cloned()
                    .ok_or(ProxyError::NoAvailableProvider)?;

                log::debug!(
                    "[{}] Provider: {}, model: {}, failover chain: {} providers, session: {}",
                    tag,
                    provider.name,
                    request_model,
                    providers.len(),
                    session_id
                );
                (provider, providers, current_provider_id, request_model)
            }
        };

        Ok(Self {
            start_time,
            app_config,
            provider,
            providers,
            current_provider_id,
            request_model,
            outbound_model: None,
            tag,
            app_type_str,
            app_type,
            session_id,
            session_client_provided: session_result.client_provided,
            rectifier_config,
            optimizer_config,
            copilot_optimizer_config,
            is_stack,
        })
    }

    /// Extract the model name from the URI (Gemini only)
    ///
    /// The Gemini API model name is in the URI, in a format like:
    /// `/v1beta/models/gemini-pro:generateContent`
    pub fn with_model_from_uri(mut self, uri: &axum::http::Uri) -> Self {
        // Use path() rather than path_and_query(): the model name must be parsed from the path
        // segment, otherwise GET /v1beta/models/<id>?key=... would append the query to
        // request_model.
        let endpoint = uri.path();

        self.request_model =
            extract_gemini_model_from_path(endpoint).unwrap_or_else(|| "unknown".to_string());

        self
    }

    /// Create the RequestForwarder
    ///
    /// Uses the shared ProviderRouter so that circuit breaker state persists across requests
    ///
    /// Rules for which config applies:
    /// - Failover on: timeout settings apply normally (0 means timeout disabled)
    /// - Failover off: timeout settings don't apply (all passed as 0)
    pub fn create_forwarder(&self, state: &ProxyState) -> RequestForwarder {
        let (non_streaming_timeout, first_byte_timeout, idle_timeout) =
            if self.app_config.auto_failover_enabled {
                // Failover on: use the configured values (0 = timeout disabled)
                (
                    self.app_config.non_streaming_timeout as u64,
                    self.app_config.streaming_first_byte_timeout as u64,
                    self.app_config.streaming_idle_timeout as u64,
                )
            } else {
                // Failover off: don't enable the timeout settings
                log::debug!(
                    "[{}] Failover disabled, timeout configs are bypassed",
                    self.tag
                );
                (0, 0, 0)
            };

        // With failover off, force max_retries=0 (try only 1 provider), consistent with the "no
        // timeout + no switching" semantics.
        let max_retries = if self.app_config.auto_failover_enabled {
            self.app_config.max_retries
        } else {
            0
        };

        RequestForwarder::new(
            state.provider_router.clone(),
            non_streaming_timeout,
            state.status.clone(),
            state.current_providers.clone(),
            state.gemini_shadow.clone(),
            state.codex_chat_history.clone(),
            state.failover_manager.clone(),
            state.app_handle.clone(),
            self.current_provider_id.clone(),
            self.session_id.clone(),
            self.session_client_provided,
            first_byte_timeout,
            idle_timeout,
            self.rectifier_config.clone(),
            self.optimizer_config.clone(),
            self.copilot_optimizer_config.clone(),
            max_retries,
        )
        .stack_request(self.is_stack)
    }

    /// Get the provider list (used for failover)
    ///
    /// Returns the providers already selected when the context was created, to avoid calling
    /// select_providers() again
    pub fn get_providers(&self) -> Vec<Provider> {
        self.providers.clone()
    }

    /// Compute the request latency (milliseconds)
    #[inline]
    pub fn latency_ms(&self) -> u64 {
        self.start_time.elapsed().as_millis() as u64
    }

    /// Get the streaming timeout config
    ///
    /// Rules for which config applies:
    /// - Failover on: return the configured values (0 means the timeout check is disabled)
    /// - Failover off: return 0 (timeout check disabled)
    #[inline]
    pub fn streaming_timeout_config(&self) -> StreamingTimeoutConfig {
        if self.app_config.auto_failover_enabled {
            // Failover on: use the configured values (0 = timeout disabled)
            StreamingTimeoutConfig {
                first_byte_timeout: self.app_config.streaming_first_byte_timeout as u64,
                idle_timeout: self.app_config.streaming_idle_timeout as u64,
            }
        } else {
            // Failover off: disable the streaming timeout check
            StreamingTimeoutConfig {
                first_byte_timeout: 0,
                idle_timeout: 0,
            }
        }
    }
}

/// Pull the Gemini model name out of an API path.
///
/// Accepts forms like `/v1beta/models/gemini-pro:generateContent`,
/// `/v1/models/gemini-1.5-flash`, `gemini/v1beta/models/<model>:streamGenerateContent`.
/// Returns `None` when no `models/<name>` segment is present.
pub(crate) fn extract_gemini_model_from_path(endpoint: &str) -> Option<String> {
    let segments: Vec<&str> = endpoint.split('/').collect();
    segments
        .iter()
        .position(|s| *s == "models")
        .and_then(|i| segments.get(i + 1).copied())
        // Defensive trimming: even if the caller passes a string with ? or :action, keep only the
        // model id itself
        .map(|s| s.split('?').next().unwrap_or(s))
        .map(|s| s.split(':').next().unwrap_or(s))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::extract_gemini_model_from_path;

    #[test]
    fn extract_model_with_action() {
        assert_eq!(
            extract_gemini_model_from_path("/v1beta/models/gemini-pro:generateContent").as_deref(),
            Some("gemini-pro"),
        );
    }

    #[test]
    fn extract_model_with_dotted_version() {
        assert_eq!(
            extract_gemini_model_from_path("/v1beta/models/gemini-1.5-flash:streamGenerateContent")
                .as_deref(),
            Some("gemini-1.5-flash"),
        );
    }

    #[test]
    fn extract_model_without_action() {
        assert_eq!(
            extract_gemini_model_from_path("/v1/models/gemini-1.5-pro").as_deref(),
            Some("gemini-1.5-pro"),
        );
    }

    #[test]
    fn extract_model_with_proxy_prefix() {
        assert_eq!(
            extract_gemini_model_from_path("/gemini/v1beta/models/gemini-2.0-flash:countTokens")
                .as_deref(),
            Some("gemini-2.0-flash"),
        );
    }

    #[test]
    fn extract_model_with_query_string() {
        assert_eq!(
            extract_gemini_model_from_path("/v1beta/models/gemini-pro:generateContent?key=abc")
                .as_deref(),
            Some("gemini-pro"),
        );
    }

    #[test]
    fn extract_model_missing_segment() {
        assert_eq!(extract_gemini_model_from_path("/v1beta/operations"), None);
    }

    #[test]
    fn extract_model_trailing_models_segment() {
        // `/v1beta/models` (list endpoint) has no following segment → None.
        assert_eq!(extract_gemini_model_from_path("/v1beta/models"), None);
    }

    #[test]
    fn extract_model_get_with_query_only() {
        // GET /v1beta/models/<id>?key=... has no action verb, so splitting on ':' alone would
        // carry the query into the model name.
        // After the fix the query should be stripped.
        assert_eq!(
            extract_gemini_model_from_path("/v1beta/models/gemini-pro?key=abc").as_deref(),
            Some("gemini-pro"),
        );
    }

    #[test]
    fn extract_model_get_with_proxy_prefix_and_query() {
        assert_eq!(
            extract_gemini_model_from_path("/gemini/v1beta/models/gemini-2.0-flash?key=abc")
                .as_deref(),
            Some("gemini-2.0-flash"),
        );
    }
}
