//! Request forwarder
//!
//! Responsible for forwarding requests to upstream providers, with failover support

use super::hyper_client::{ProxyResponse, MAX_RESPONSE_BODY_BYTES};
use super::{
    body_filter::filter_private_params_with_whitelist,
    content_encoding::{decompress_body_with_limit, get_content_encoding},
    error::*,
    failover_switch::FailoverSwitchManager,
    json_canonical::{canonicalize_value, short_value_hash},
    log_codes::fwd as log_fwd,
    opaque_state_rectifier::{
        carries_encrypted_agent_task, detect_opaque_state_rejection, rectify_opaque_state,
        unreadable_agent_task_error, OpaqueStateRejection,
    },
    provider_router::ProviderRouter,
    providers::{
        codex_chat_history::CodexChatHistoryStore, gemini_shadow::GeminiShadowStore, get_adapter,
        AuthInfo, AuthStrategy, ProviderAdapter, ProviderType,
    },
    thinking_budget_rectifier::{rectify_thinking_budget, should_rectify_thinking_budget},
    thinking_rectifier::{
        normalize_thinking_type, rectify_anthropic_request, should_rectify_thinking_signature,
    },
    types::{CopilotOptimizerConfig, OptimizerConfig, ProxyStatus, RectifierConfig},
    ProxyError,
};
use crate::commands::{CodexOAuthState, CopilotAuthState, XaiOAuthState};
use crate::proxy::providers::copilot_auth::{CopilotAuthError, CopilotAuthManager};
use crate::proxy::providers::copilot_model_map::{
    CopilotProtocol, CopilotTransport, ResolvedCopilotModel,
};
use crate::proxy::providers::xai_oauth_auth::XaiOAuthManager;
use crate::{
    app_config::AppType,
    provider::{CodexCopilotApiFormat, LocalProxyRequestOverrides, Provider},
};
use bytes::Bytes;
use futures::StreamExt;
use http::Extensions;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tauri::Manager;
use tokio::sync::RwLock;

const PROXY_AUTH_PLACEHOLDER: &str = "PROXY_MANAGED";

/// Whether the upstream belongs to the OpenCode gateway (`opencode.ai`).
///
/// That gateway (<https://opencode.ai/docs/go/>) expects clients to identify
/// themselves with a `User-Agent` and to carry a **stable per-conversation**
/// session id in `x-opencode-session`; a request without the session header is
/// rejected with `400 MissingSessionID`. Claude Code and Codex already send
/// headers the gateway recognises, Claude Desktop does not - the proxy fills
/// the gap (see the injection site in `forward`).
fn is_opencode_upstream(upstream_host: Option<&str>) -> bool {
    upstream_host
        .map(|host| {
            let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
            host.trim_matches(['[', ']']).to_ascii_lowercase()
        })
        .is_some_and(|host| host == "opencode.ai" || host.ends_with(".opencode.ai"))
}

/// Derive a session id that stays **stable within one conversation**: a digest
/// of the system prompt plus the first user message.
///
/// The gateway uses the session id for upstream routing and prompt caching, so
/// it must not change between the turns of a conversation. Claude Desktop hands
/// MultiClaude a fresh id on every request, which defeats that; hashing the
/// conversation prefix keeps the id stable while still separating conversations.
fn conversation_fingerprint(body: &Value) -> Option<String> {
    let mut hasher = Sha256::new();
    let mut fed = false;
    if let Some(system) = body.get("system") {
        hasher.update(without_cache_control(system).to_string().as_bytes());
        fed = true;
    }
    if let Some(first_user) = body
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| {
            messages
                .iter()
                .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        })
    {
        hasher.update(without_cache_control(first_user).to_string().as_bytes());
        fed = true;
    }
    if !fed {
        return None;
    }
    let digest = format!("{:x}", hasher.finalize());
    Some(format!("ccsw-{}", &digest[..32]))
}

/// A stable session header the client already sends and the gateway recognises
/// natively (Claude Code, Codex). Checked before deriving an id of our own.
fn native_session_header(headers: &http::HeaderMap) -> Option<&str> {
    [
        "x-claude-code-session-id",
        "session-id",
        "session_id",
        "x-session-id",
    ]
    .iter()
    .find_map(|name| {
        headers
            .get(*name)?
            .to_str()
            .ok()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

/// Pick the value for `x-opencode-session`, most stable identity first: a native
/// session header the client already sends, the client-provided session id, the
/// conversation fingerprint, then the generated id.
fn pick_opencode_session<'a>(
    native: Option<&'a str>,
    client_provided: Option<&'a str>,
    fingerprint: Option<&'a str>,
    generated: &'a str,
) -> Option<String> {
    [native, client_provided, fingerprint, Some(generated)]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .map(str::to_string)
}

/// Clone `value` without any `cache_control` key, at any depth.
///
/// Clients move that marker between messages as the conversation grows (Claude
/// Code puts it on the first user message, then on the last one), so hashing it
/// would change the session id once, mid-conversation.
fn without_cache_control(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| key.as_str() != "cache_control")
                .map(|(key, value)| (key.clone(), without_cache_control(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(without_cache_control).collect()),
        other => other.clone(),
    }
}

fn codex_bearer_access_token(headers: &http::HeaderMap) -> Option<&str> {
    let authorization = headers
        .get(http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .trim();
    let mut parts = authorization.split_whitespace();
    let scheme = parts.next()?;
    let token = parts.next()?;
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() || parts.next().is_some() {
        return None;
    }
    Some(token)
}

fn validate_codex_official_authorization(
    headers: &http::HeaderMap,
    provider: &Provider,
    expected_chatgpt_account_id: Option<&str>,
    managed_session_matches: Option<bool>,
) -> Result<(), ProxyError> {
    let authorization = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::trim);
    match authorization {
        None | Some("") => Err(ProxyError::AuthError(
            "Codex 官方登录不可用，请先在 Codex 中完成 ChatGPT 登录".to_string(),
        )),
        // Requests carrying the placeholder key have two sources: a Codex process that hasn't
        // reloaded its config; or an old session created with a third-party provider before the
        // switch (Codex records the provider per session and goes to the dormant custom table,
        // even after a restart).
        Some(value) if value.contains(PROXY_AUTH_PLACEHOLDER) => Err(ProxyError::AuthError(
            "已切换到 OpenAI 官方供应商，但这个请求仍按第三方供应商的配置发出。如果这是切换前用第三方供应商创建的旧会话，它会一直沿用原供应商，重启也无效，请新建会话继续；否则请重启 Codex 以加载官方登录配置".to_string(),
        )),
        Some(_) => {
            let managed_account_id = provider
                .meta
                .as_ref()
                .and_then(|meta| meta.managed_account_id_for("codex_oauth"))
                .map(|account_id| account_id.trim().to_string())
                .filter(|account_id| !account_id.is_empty());
            if managed_account_id.is_some() {
                let request_account_id = headers
                    .get("chatgpt-account-id")
                    .and_then(|value| value.to_str().ok())
                    .map(str::trim)
                    .filter(|account_id| !account_id.is_empty());
                if request_account_id != expected_chatgpt_account_id
                    || managed_session_matches != Some(true)
                {
                    return Err(ProxyError::AuthError(
                        "当前 Codex 会话未加载所选 ChatGPT 账号，请重启 Codex 或新建会话后重试"
                            .to_string(),
                    ));
                }
            }
            Ok(())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexUpstreamFormat {
    NativeResponses,
    ChatCompletions,
    Anthropic,
}

struct CopilotRequestContext {
    classification: super::copilot_optimizer::CopilotClassification,
    request_id: Option<String>,
    interaction_id: Option<String>,
}

impl CopilotRequestContext {
    fn apply_headers(
        &self,
        headers: &mut Vec<(http::HeaderName, http::HeaderValue)>,
        request_classification: bool,
    ) -> Result<(), ProxyError> {
        let request_id = self
            .request_id
            .as_deref()
            .map(http::HeaderValue::from_str)
            .transpose()
            .map_err(|_| ProxyError::ConfigError("Invalid Copilot request ID".to_string()))?;
        let interaction_id = self
            .interaction_id
            .as_deref()
            .map(http::HeaderValue::from_str)
            .transpose()
            .map_err(|_| ProxyError::ConfigError("Invalid Copilot interaction ID".to_string()))?;

        for (name, value) in headers.iter_mut() {
            match name.as_str() {
                "x-initiator" if request_classification => {
                    *value = http::HeaderValue::from_static(self.classification.initiator);
                }
                "x-interaction-type" if self.classification.is_subagent => {
                    *value = http::HeaderValue::from_static("conversation-subagent");
                }
                "x-request-id" | "x-agent-task-id" => {
                    if let Some(request_id) = &request_id {
                        *value = request_id.clone();
                    }
                }
                _ => {}
            }
        }

        if let Some(interaction_id) = interaction_id {
            headers.push((
                http::HeaderName::from_static("x-interaction-id"),
                interaction_id,
            ));
        }
        if self.classification.is_subagent {
            log::info!(
                "[Copilot] 子代理请求: x-initiator=agent, x-interaction-type=conversation-subagent"
            );
        }
        Ok(())
    }
}

pub struct ForwardResult {
    pub response: ProxyResponse,
    pub provider: Provider,
    pub claude_api_format: Option<String>,
    /// Wire format selected for this specific Codex Responses request.
    ///
    /// Copilot chooses this per model, so response handlers must consume this
    /// value rather than re-deriving the format from static provider metadata.
    pub codex_upstream_format: Option<CodexUpstreamFormat>,
    /// Model name actually sent upstream (the true value after routing takeover / model mapping).
    ///
    /// usage attribution must not rely on ctx.request_model (the client alias before mapping):
    /// when the upstream response lacks model or echoes the alias, takeover traffic would be
    /// recorded as claude-* and billed at its pricing.
    pub outbound_model: Option<String>,
    /// Active connection RAII guard: travels with the response to response_processor /
    /// handle_claude_transform and is finally moved into the streaming body future (or the
    /// non-streaming response scope), covering the whole response lifecycle.
    pub(crate) connection_guard: Option<ActiveConnectionGuard>,
}

pub struct ForwardError {
    pub error: ProxyError,
    pub provider: Option<Provider>,
}

/// Active connection RAII guard
///
/// On construction it does `ProxyStatus.active_connections` +1; on Drop it schedules an async task
/// on the tokio runtime to do -1, which makes it possible to move the guard into the streaming
/// body future (the guard is dropped with the future when the stream ends naturally).
///
/// Design motivation: the -1 used to happen synchronously at the exit of `forward_with_retry`, but
/// the body of a streaming response actually keeps yielding bytes inside
/// `create_logged_passthrough_stream`, so the UI's `active_connections` count went to zero too
/// early. The RAII guard lets the Rust type system drive the "decrement", with no manual call
/// needed on every exit path.
pub(crate) struct ActiveConnectionGuard {
    status: Arc<RwLock<ProxyStatus>>,
}

impl ActiveConnectionGuard {
    pub(crate) async fn acquire(status: Arc<RwLock<ProxyStatus>>) -> Self {
        {
            let mut s = status.write().await;
            s.active_connections = s.active_connections.saturating_add(1);
        }
        Self { status }
    }
}

impl Drop for ActiveConnectionGuard {
    fn drop(&mut self) {
        // Drop can't await: schedule the decrement on the tokio runtime
        let status = self.status.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let mut s = status.write().await;
                s.active_connections = s.active_connections.saturating_sub(1);
            });
        }
        // Silently lose the count when there is no runtime (only used for UI display, eventual
        // consistency is acceptable)
    }
}

pub struct RequestForwarder {
    /// Shared ProviderRouter (holds circuit breaker state)
    router: Arc<ProviderRouter>,
    status: Arc<RwLock<ProxyStatus>>,
    current_providers: Arc<RwLock<std::collections::HashMap<String, (String, String)>>>,
    gemini_shadow: Arc<GeminiShadowStore>,
    codex_chat_history: Arc<CodexChatHistoryStore>,
    /// Failover switch manager
    failover_manager: Arc<FailoverSwitchManager>,
    /// AppHandle, used to emit events and update the tray
    app_handle: Option<tauri::AppHandle>,
    /// "Current provider ID" at the start of the request (used to decide whether the UI/tray needs
    /// syncing)
    current_provider_id_at_start: String,
    /// Proxy session ID (used for Gemini Native shadow replay)
    session_id: String,
    /// Whether the session ID was provided by the client; a generated value must not serve as the
    /// upstream cache identity.
    session_client_provided: bool,
    /// Rectifier config
    rectifier_config: RectifierConfig,
    /// Optimizer config
    optimizer_config: OptimizerConfig,
    /// Copilot optimizer config
    copilot_optimizer_config: CopilotOptimizerConfig,
    /// Non-streaming request timeout (seconds)
    non_streaming_timeout: std::time::Duration,
    /// Timeout waiting for streaming response headers (seconds)
    streaming_first_byte_timeout: std::time::Duration,
    /// Maximum number of providers a single client request tries.
    ///
    /// Derived from `AppProxyConfig.max_retries` (UI: "Retry count on request failure, 0-10"):
    /// `max_attempts = max_retries + 1`, so max_retries=0 means only one provider is tried and
    /// max_retries=3 (default) means at most 4. The loop is also naturally bounded by
    /// providers.len().
    max_attempts: usize,
    /// Request for a Stack model (`mode::stack`): kept on the struct so it still applies when the
    /// rectifier retry calls `forward()` again. See [`Self::routing_state_enabled`].
    stack_request: bool,
}

impl RequestForwarder {
    /// Preventive media degradation: replace image blocks with a marker for text-only models
    /// before sending.
    ///
    /// Governed by `enabled && request_media_fallback`; within that, the "heuristic model list
    /// prediction" is additionally governed by `request_media_heuristic` on its own (an explicit
    /// text-only declaration always applies).
    /// Returns the number of image blocks replaced (0 = not triggered or switch off).
    fn apply_media_prevention(&self, body: &mut Value, provider: &Provider) -> usize {
        if !(self.rectifier_config.enabled && self.rectifier_config.request_media_fallback) {
            return 0;
        }
        let replaced_images = super::media_sanitizer::replace_images_for_text_only_model(
            body,
            provider,
            self.rectifier_config.request_media_heuristic,
        );
        if replaced_images > 0 {
            let model = body.get("model").and_then(Value::as_str).unwrap_or("");
            log::info!(
                "[Media] Replaced {replaced_images} image block(s) with {} for text-only provider={}, model={}",
                super::media_sanitizer::UNSUPPORTED_IMAGE_MARKER,
                provider.id,
                model
            );
        }
        replaced_images
    }

    /// Reactive media retry decision: after the upstream errors because of image input, whether to
    /// replace the image blocks and retry once against the same provider.
    ///
    /// Governed by `enabled && request_media_fallback`; `request_media_heuristic` is not involved:
    /// this is pure recovery after an "observed" upstream error, not a prediction, so the
    /// heuristic switch is irrelevant.
    fn media_retry_should_trigger(
        &self,
        adapter_name: &str,
        already_retried: bool,
        provider_body: &Value,
        error: &ProxyError,
    ) -> bool {
        matches!(adapter_name, "Claude" | "Codex")
            && self.rectifier_config.enabled
            && self.rectifier_config.request_media_fallback
            && !already_retried
            && super::media_sanitizer::contains_image_blocks(provider_body)
            && super::media_sanitizer::is_unsupported_image_error(error)
    }

    /// Reactive ciphertext retry decision: when a passed-through Responses upstream rejects
    /// ciphertext in the request that was issued by someone else, return which state to remove and
    /// retry once against the same provider.
    ///
    /// Upstreams converted to Chat / Anthropic never receive this ciphertext and don't take part.
    /// Governed by the rectifier master switch.
    fn opaque_state_retry_rejection(
        &self,
        app_type: &AppType,
        provider: &Provider,
        codex_upstream_format: Option<CodexUpstreamFormat>,
        already_retried: bool,
        request: &Value,
        error: &ProxyError,
    ) -> Option<OpaqueStateRejection> {
        if already_retried
            || !matches!(app_type, AppType::Codex | AppType::GrokBuild)
            || codex_upstream_format != Some(CodexUpstreamFormat::NativeResponses)
        {
            return None;
        }
        let codex_third_party = matches!(app_type, AppType::Codex)
            && !super::providers::is_codex_official_provider(provider);
        detect_opaque_state_rejection(error, &self.rectifier_config, request, codex_third_party)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        router: Arc<ProviderRouter>,
        non_streaming_timeout: u64,
        status: Arc<RwLock<ProxyStatus>>,
        current_providers: Arc<RwLock<std::collections::HashMap<String, (String, String)>>>,
        gemini_shadow: Arc<GeminiShadowStore>,
        codex_chat_history: Arc<CodexChatHistoryStore>,
        failover_manager: Arc<FailoverSwitchManager>,
        app_handle: Option<tauri::AppHandle>,
        current_provider_id_at_start: String,
        session_id: String,
        session_client_provided: bool,
        streaming_first_byte_timeout: u64,
        _streaming_idle_timeout: u64,
        rectifier_config: RectifierConfig,
        optimizer_config: OptimizerConfig,
        copilot_optimizer_config: CopilotOptimizerConfig,
        max_retries: u32,
    ) -> Self {
        // max_retries means "retries after failure", so the attempt limit = retries + 1.
        // saturating_add prevents u32::MAX + 1 from overflowing.
        let max_attempts = (max_retries as usize).saturating_add(1);
        Self {
            router,
            status,
            current_providers,
            gemini_shadow,
            codex_chat_history,
            failover_manager,
            app_handle,
            current_provider_id_at_start,
            session_id,
            session_client_provided,
            rectifier_config,
            optimizer_config,
            copilot_optimizer_config,
            non_streaming_timeout: std::time::Duration::from_secs(non_streaming_timeout),
            streaming_first_byte_timeout: std::time::Duration::from_secs(
                streaming_first_byte_timeout,
            ),
            max_attempts,
            stack_request: false,
        }
    }

    /// Mark as a Stack model request.
    pub fn stack_request(mut self, stack_request: bool) -> Self {
        self.stack_request = stack_request;
        self
    }

    /// Does this request read and write routing state: circuit breaker (permits, results, health),
    /// "in use", proxy statistics (total, success rate, failover count, last error, active
    /// connections), failover switching. Stack model requests are completely separate from normal
    /// routing and touch none of it; only the usage log is still recorded per provider as usual.
    /// Ask this first too for any routing state added in the future.
    fn routing_state_enabled(&self) -> bool {
        !self.stack_request
    }

    /// The model name in the request body is already this provider's upstream name (Stack model
    /// request): no role-based mapping and no replacement with the model configured in the row.
    /// Ask this first too for any model rewrite added in the future.
    fn keeps_resolved_model(&self) -> bool {
        self.stack_request
    }

    async fn record_success_result(
        &self,
        provider_id: &str,
        app_type: &str,
        used_half_open_permit: bool,
    ) {
        if used_half_open_permit {
            if let Err(e) = self
                .router
                .record_result(provider_id, app_type, true, true, None)
                .await
            {
                log::warn!(
                    "[{app_type}] 记录 Provider 成功结果失败: provider_id={provider_id}, error={e}"
                );
            }
            return;
        }

        let router = self.router.clone();
        let provider_id = provider_id.to_string();
        let app_type = app_type.to_string();
        tokio::spawn(async move {
            if let Err(e) = router
                .record_result(&provider_id, &app_type, false, true, None)
                .await
            {
                log::warn!(
                    "[{app_type}] 异步记录 Provider 成功结果失败: provider_id={provider_id}, error={e}"
                );
            }
        });
    }

    /// Common wrap-up after a failed rectification retry (thinking signature or budget).
    ///
    /// `None` means the circuit breaker has been recorded and `last_error`/`last_provider`
    /// accumulated, and the caller should `continue` so the next provider carries on with
    /// failover;
    /// `Some(ForwardError)` means it is a client error that no provider can fix, and the caller
    /// should `return` it directly to the client.
    #[allow(clippy::too_many_arguments)]
    async fn handle_rectifier_retry_failure(
        &self,
        retry_err: ProxyError,
        provider: &Provider,
        app_type_str: &str,
        used_half_open_permit: bool,
        rectifier_label: &str,
        last_error: &mut Option<ProxyError>,
        last_provider: &mut Option<Provider>,
    ) -> Option<ForwardError> {
        // Provider error: this provider's upstream/network really has a problem and the next
        // provider may work → continue failover.
        // Client error: the request is still invalid after rectification and the next provider
        // can't fix it either → return directly.
        let is_provider_error = match &retry_err {
            ProxyError::Timeout(_) | ProxyError::ForwardFailed(_) => true,
            ProxyError::UpstreamError { status, .. } => *status >= 500,
            _ => false,
        };

        if is_provider_error {
            self.record_provider_failure(
                provider,
                app_type_str,
                used_half_open_permit,
                &retry_err,
                format!(
                    "Provider {} {rectifier_label}重试失败: {}",
                    provider.name, retry_err
                ),
            )
            .await;
            *last_error = Some(retry_err);
            *last_provider = Some(provider.clone());
            return None;
        }

        Some(
            self.finish_neutral_failure(retry_err, provider, app_type_str, used_half_open_permit)
                .await,
        )
    }

    // The bookkeeping that wraps up one attempt and one client request (circuit breaker, "in
    // use", proxy statistics, failover switching) all goes through the methods below, not written
    // directly in the retry loop.

    /// Start trying a provider: show in the UI which one is being tried.
    async fn note_attempt(&self, provider: &Provider) {
        if !self.routing_state_enabled() {
            return;
        }
        let mut status = self.status.write().await;
        status.current_provider = Some(provider.name.clone());
        status.current_provider_id = Some(provider.id.clone());
    }

    /// Request succeeded: record a circuit breaker success, update "in use" and success
    /// statistics. If the provider actually used isn't the one from the start of the request,
    /// count one failover and asynchronously switch the current provider over (syncing UI/tray).
    async fn finish_success(
        &self,
        provider: &Provider,
        app_type_str: &str,
        used_half_open_permit: bool,
        (response, claude_api_format, outbound_model): (
            ProxyResponse,
            Option<String>,
            Option<String>,
        ),
        codex_upstream_format: Option<CodexUpstreamFormat>,
    ) -> ForwardResult {
        let result = ForwardResult {
            response,
            provider: provider.clone(),
            claude_api_format,
            codex_upstream_format,
            outbound_model,
            connection_guard: None,
        };
        if !self.routing_state_enabled() {
            return result;
        }

        // The normal closed circuit breaker state is recorded asynchronously so it doesn't block
        // the first packet of the streaming return; a HalfOpen probe is still awaited
        // synchronously so the permit and breaker state are released promptly.
        self.record_success_result(&provider.id, app_type_str, used_half_open_permit)
            .await;

        {
            let mut current_providers = self.current_providers.write().await;
            current_providers.insert(
                app_type_str.to_string(),
                (provider.id.clone(), provider.name.clone()),
            );
        }

        {
            let mut status = self.status.write().await;
            status.success_requests += 1;
            status.last_error = None;
            if self.current_provider_id_at_start.as_str() != provider.id.as_str() {
                status.failover_count += 1;

                let fm = self.failover_manager.clone();
                let ah = self.app_handle.clone();
                let pid = provider.id.clone();
                let pname = provider.name.clone();
                let at = app_type_str.to_string();
                tokio::spawn(async move {
                    let _ = fm.try_switch(ah.as_ref(), &at, &pid, &pname).await;
                });
            }
            refresh_success_rate(&mut status);
        }

        result
    }

    /// This provider itself has a problem (the next one may work): record a circuit breaker
    /// failure and update the last error. The caller then tries the next one.
    async fn record_provider_failure(
        &self,
        provider: &Provider,
        app_type_str: &str,
        used_half_open_permit: bool,
        error: &ProxyError,
        last_error: String,
    ) {
        if !self.routing_state_enabled() {
            return;
        }
        let _ = self
            .router
            .record_result(
                &provider.id,
                app_type_str,
                used_half_open_permit,
                false,
                Some(error.to_string()),
            )
            .await;
        self.status.write().await.last_error = Some(last_error);
    }

    /// Failure not counted by the circuit breaker (client error, still rejected after
    /// rectification): only release the HalfOpen slot, and record this request as failed.
    async fn finish_neutral_failure(
        &self,
        error: ProxyError,
        provider: &Provider,
        app_type_str: &str,
        used_half_open_permit: bool,
    ) -> ForwardError {
        if self.routing_state_enabled() {
            self.router
                .release_permit_neutral(&provider.id, app_type_str, used_half_open_permit)
                .await;
            self.record_failed_request(error.to_string()).await;
        }
        ForwardError {
            error,
            provider: Some(provider.clone()),
        }
    }

    /// This client request ultimately failed: increment the failure count, record the error,
    /// recompute the success rate.
    async fn record_failed_request(&self, last_error: String) {
        if !self.routing_state_enabled() {
            return;
        }
        let mut status = self.status.write().await;
        status.failed_requests += 1;
        status.last_error = Some(last_error);
        refresh_success_rate(&mut status);
    }

    /// Forward the request (with failover)
    ///
    /// This is a thin wrapper: it records `total_requests` once per client request / adjusts
    /// `active_connections` / refreshes `last_request_at`, and no matter which exit path inner
    /// takes, `active_connections` is reclaimed on the way out. Per-attempt concerns
    /// (success/failure/circuit breaking etc.) are still updated by inner itself in
    /// `success_requests` / `failed_requests`.
    #[allow(clippy::too_many_arguments)]
    pub async fn forward_with_retry(
        &self,
        app_type: &AppType,
        method: http::Method,
        endpoint: &str,
        body: Value,
        headers: axum::http::HeaderMap,
        extensions: Extensions,
        providers: Vec<Provider>,
    ) -> Result<ForwardResult, ForwardError> {
        if !self.routing_state_enabled() {
            return self
                .forward_with_retry_inner(
                    app_type, method, endpoint, body, headers, extensions, providers,
                )
                .await;
        }
        let guard = ActiveConnectionGuard::acquire(self.status.clone()).await;
        {
            let mut s = self.status.write().await;
            s.total_requests = s.total_requests.saturating_add(1);
            s.last_request_at = Some(chrono::Utc::now().to_rfc3339());
        }
        let result = self
            .forward_with_retry_inner(
                app_type, method, endpoint, body, headers, extensions, providers,
            )
            .await;
        // Inject the guard into the Ok result so it travels with the response to
        // response_processor and is only really dropped inside the streaming body future.
        // Err path: the guard is dropped automatically in the function scope when the return
        // value lands.
        result.map(|mut fr| {
            fr.connection_guard = Some(guard);
            fr
        })
    }

    /// The actual forwarding logic (without the client-level entry/exit counting)
    ///
    /// # Arguments
    /// * `app_type` - app type
    /// * `method` - HTTP method of the client request (passed through to the upstream, supports
    ///   GET/POST etc.)
    /// * `endpoint` - API endpoint
    /// * `body` - request body
    /// * `headers` - request headers
    /// * `providers` - list of already selected providers (supplied by RequestContext to avoid
    ///   calling select_providers again)
    #[allow(clippy::too_many_arguments)]
    async fn forward_with_retry_inner(
        &self,
        app_type: &AppType,
        method: http::Method,
        endpoint: &str,
        body: Value,
        headers: axum::http::HeaderMap,
        extensions: Extensions,
        providers: Vec<Provider>,
    ) -> Result<ForwardResult, ForwardError> {
        // Get the adapter
        let adapter = get_adapter(app_type).ok_or_else(|| ForwardError {
            error: ProxyError::ConfigError(format!(
                "{} does not support proxy routing",
                app_type.as_str()
            )),
            provider: None,
        })?;
        let app_type_str = app_type.as_str();

        if providers.is_empty() {
            return Err(ForwardError {
                error: ProxyError::NoAvailableProvider,
                provider: None,
            });
        }

        let mut last_error = None;
        let mut last_provider = None;
        let mut attempted_providers = 0usize;

        // Skip the circuit breaker check in the single provider scenario (when failover is off);
        // Stack model requests don't touch the circuit breaker.
        let bypass_circuit_breaker = providers.len() == 1 || !self.routing_state_enabled();

        // Try each provider in turn
        for provider in providers.iter() {
            // Rectifier retry flags: held separately per provider, so a flag can't short-circuit
            // failover across providers. When the first provider is knocked out by a 5xx/timeout
            // after rectification, the next one can still go through the rectification flow with
            // the rectified request body
            let mut rectifier_retried = false;
            let mut budget_rectifier_retried = false;
            let mut media_rectifier_retried = false;
            let mut opaque_rectifier_retried = false;

            // Limit check: respect the "retry count" the user configured in
            // AppProxyConfig.max_retries.
            // Placed before the circuit breaker allow check, to avoid taking a HalfOpen probe
            // slot when already over the limit.
            if attempted_providers >= self.max_attempts {
                log::warn!(
                    "[{app_type_str}] 已达最大尝试次数上限 ({}/{}), 停止故障转移",
                    attempted_providers,
                    self.max_attempts
                );
                break;
            }

            // Acquire a circuit breaker permit before sending the request (HalfOpen takes a probe
            // slot).
            // Skip this check in the single provider scenario, to avoid the circuit breaker
            // blocking all requests
            let (allowed, used_half_open_permit) = if bypass_circuit_breaker {
                (true, false)
            } else {
                let permit = self
                    .router
                    .allow_provider_request(&provider.id, app_type_str)
                    .await;
                (permit.allowed, permit.used_half_open_permit)
            };

            if !allowed {
                continue;
            }

            // PRE-SEND optimizer: each provider decides independently whether to optimize.
            // Clone body so that Bedrock optimization fields don't leak to non-Bedrock providers
            // (failover scenario)
            let mut provider_body =
                if self.optimizer_config.enabled && is_bedrock_provider(provider) {
                    let mut b = body.clone();
                    if self.optimizer_config.thinking_optimizer {
                        super::thinking_optimizer::optimize(&mut b, &self.optimizer_config);
                    }
                    if self.optimizer_config.cache_injection {
                        super::cache_injector::inject(&mut b, &self.optimizer_config);
                    }
                    b
                } else {
                    body.clone()
                };

            attempted_providers += 1;

            // Update the current provider info in the status (a per-attempt identifier)
            //
            // total_requests / last_request_at / active_connections are already handled centrally
            // at the client request level by the forward_with_retry wrapper; here we only refresh
            // the "which provider is being tried" display field.
            self.note_attempt(provider).await;

            // Forward the request (each provider is tried only once, retries are controlled by
            // the client)
            let mut attempted_codex_upstream_format = None;
            match self
                .forward(
                    app_type,
                    &method,
                    provider,
                    endpoint,
                    &provider_body,
                    &headers,
                    &extensions,
                    adapter.as_ref(),
                    &mut attempted_codex_upstream_format,
                )
                .await
            {
                Ok(forwarded) => {
                    return Ok(self
                        .finish_success(
                            provider,
                            app_type_str,
                            used_half_open_permit,
                            forwarded,
                            attempted_codex_upstream_format,
                        )
                        .await);
                }
                Err(mut e) => {
                    // Detect whether the rectifier needs to be triggered (Claude/ClaudeAuth
                    // providers only)
                    let provider_type = ProviderType::from_app_type_and_config(app_type, provider);
                    let is_anthropic_provider = matches!(
                        provider_type,
                        Some(ProviderType::Claude | ProviderType::ClaudeAuth)
                    );
                    let mut signature_rectifier_non_retryable_client_error = false;

                    if self.media_retry_should_trigger(
                        adapter.name(),
                        media_rectifier_retried,
                        &provider_body,
                        &e,
                    ) {
                        let mut media_body = provider_body.clone();
                        let replaced_images =
                            super::media_sanitizer::replace_image_blocks_with_marker(
                                &mut media_body,
                            );

                        if replaced_images > 0 {
                            let _ = std::mem::replace(&mut media_rectifier_retried, true);
                            let model = media_body
                                .get("model")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            log::info!(
                                "[{app_type_str}] [Media] Upstream rejected image input; retrying provider={} model={} with {replaced_images} image block(s) replaced by {}",
                                provider.id,
                                model,
                                super::media_sanitizer::UNSUPPORTED_IMAGE_MARKER
                            );

                            let mut media_retry_codex_upstream_format = None;
                            match self
                                .forward(
                                    app_type,
                                    &method,
                                    provider,
                                    endpoint,
                                    &media_body,
                                    &headers,
                                    &extensions,
                                    adapter.as_ref(),
                                    &mut media_retry_codex_upstream_format,
                                )
                                .await
                            {
                                Ok(forwarded) => {
                                    log::info!(
                                        "[{app_type_str}] [Media] Unsupported-image retry succeeded"
                                    );
                                    return Ok(self
                                        .finish_success(
                                            provider,
                                            app_type_str,
                                            used_half_open_permit,
                                            forwarded,
                                            media_retry_codex_upstream_format,
                                        )
                                        .await);
                                }
                                Err(retry_err) => {
                                    log::warn!(
                                        "[{app_type_str}] [Media] Unsupported-image retry still failed: {retry_err}"
                                    );
                                    if let Some(err) = self
                                        .handle_rectifier_retry_failure(
                                            retry_err,
                                            provider,
                                            app_type_str,
                                            used_half_open_permit,
                                            "media 降级",
                                            &mut last_error,
                                            &mut last_provider,
                                        )
                                        .await
                                    {
                                        return Err(err);
                                    }
                                    continue;
                                }
                            }
                        }
                    }

                    if let Some(rejection) = self.opaque_state_retry_rejection(
                        app_type,
                        provider,
                        attempted_codex_upstream_format,
                        opaque_rectifier_retried,
                        &provider_body,
                        &e,
                    ) {
                        // This round is an encrypted task dispatched to a subagent: the rectifier
                        // leaves it alone (see `opaque_state_rectifier`); if it is still rejected
                        // after removing other providers' state, then the task itself can't be
                        // decrypted.
                        let agent_task = carries_encrypted_agent_task(&provider_body);
                        let mut opaque_body = provider_body.clone();
                        let rectified = rectify_opaque_state(&mut opaque_body, rejection);
                        if !rectified.applied && agent_task {
                            log::warn!(
                                "[{app_type_str}] [RECT-023] provider={} 解不开子 agent 任务的密文（主、子 agent 不在同一家），不重试",
                                provider.id
                            );
                            return Err(self
                                .finish_neutral_failure(
                                    unreadable_agent_task_error(),
                                    provider,
                                    app_type_str,
                                    used_half_open_permit,
                                )
                                .await);
                        }
                        if rectified.applied {
                            let _ = std::mem::replace(&mut opaque_rectifier_retried, true);
                            log::info!(
                                "[{app_type_str}] [RECT-020] 上游拒绝了请求里别家签发的状态，去掉 {} 个推理条目、{} 个加密片段、{} 个别家 id，换掉 {} 个压缩条目后对 provider={} 重试一次",
                                rectified.removed_reasoning_items,
                                rectified.replaced_encrypted_parts,
                                rectified.removed_foreign_ids,
                                rectified.replaced_compaction_items,
                                provider.id
                            );

                            let mut opaque_retry_codex_upstream_format = None;
                            match self
                                .forward(
                                    app_type,
                                    &method,
                                    provider,
                                    endpoint,
                                    &opaque_body,
                                    &headers,
                                    &extensions,
                                    adapter.as_ref(),
                                    &mut opaque_retry_codex_upstream_format,
                                )
                                .await
                            {
                                Ok(forwarded) => {
                                    log::info!("[{app_type_str}] [RECT-021] 密文整流重试成功");
                                    return Ok(self
                                        .finish_success(
                                            provider,
                                            app_type_str,
                                            used_half_open_permit,
                                            forwarded,
                                            opaque_retry_codex_upstream_format,
                                        )
                                        .await);
                                }
                                // The retry still failed: classify this error the usual way, the
                                // same as if there had been no rectification, to decide whether
                                // it counts for the circuit breaker and whether to move to the
                                // next provider.
                                Err(retry_err) => {
                                    log::warn!(
                                        "[{app_type_str}] [RECT-022] 密文整流重试仍失败: {retry_err}"
                                    );
                                    if agent_task
                                        && self
                                            .opaque_state_retry_rejection(
                                                app_type,
                                                provider,
                                                opaque_retry_codex_upstream_format,
                                                false,
                                                &opaque_body,
                                                &retry_err,
                                            )
                                            .is_some()
                                    {
                                        log::warn!(
                                            "[{app_type_str}] [RECT-023] provider={} 解不开子 agent 任务的密文（主、子 agent 不在同一家），不再重试",
                                            provider.id
                                        );
                                        return Err(self
                                            .finish_neutral_failure(
                                                unreadable_agent_task_error(),
                                                provider,
                                                app_type_str,
                                                used_half_open_permit,
                                            )
                                            .await);
                                    }
                                    e = retry_err;
                                }
                            }
                        }
                    }

                    if is_anthropic_provider {
                        let error_message = extract_error_message(&e);
                        if should_rectify_thinking_signature(
                            error_message.as_deref(),
                            &self.rectifier_config,
                        ) {
                            // Already retried: return the error directly (non-retryable client
                            // error)
                            if rectifier_retried {
                                log::warn!("[{app_type_str}] [RECT-005] 整流器已触发过，不再重试");
                                // Don't record it in the circuit breaker, this is a client
                                // compatibility problem
                                return Err(self
                                    .finish_neutral_failure(
                                        e,
                                        provider,
                                        app_type_str,
                                        used_half_open_permit,
                                    )
                                    .await);
                            }

                            // First trigger: rectify the request body
                            let rectified = rectify_anthropic_request(&mut provider_body);

                            // Rectification had no effect: go on to try the budget rectification
                            // path, so a misjudgment doesn't short-circuit
                            if !rectified.applied {
                                log::warn!(
                                    "[{app_type_str}] [RECT-006] thinking 签名整流器触发但无可整流内容，继续检查 budget；若 budget 也未命中则按客户端错误返回"
                                );
                                signature_rectifier_non_retryable_client_error = true;
                            } else {
                                log::info!(
                                    "[{}] [RECT-001] thinking 签名整流器触发, 移除 {} thinking blocks, {} redacted_thinking blocks, {} signature fields",
                                    app_type_str,
                                    rectified.removed_thinking_blocks,
                                    rectified.removed_redacted_thinking_blocks,
                                    rectified.removed_signature_fields
                                );

                                // Mark as retried (with the current logic it always returns after
                                // the retry; the flag is kept for future extension)
                                let _ = std::mem::replace(&mut rectifier_retried, true);

                                // Retry with the same provider (not counted by the circuit
                                // breaker)
                                let mut signature_retry_codex_upstream_format = None;
                                match self
                                    .forward(
                                        app_type,
                                        &method,
                                        provider,
                                        endpoint,
                                        &provider_body,
                                        &headers,
                                        &extensions,
                                        adapter.as_ref(),
                                        &mut signature_retry_codex_upstream_format,
                                    )
                                    .await
                                {
                                    Ok(forwarded) => {
                                        log::info!("[{app_type_str}] [RECT-002] 整流重试成功");
                                        return Ok(self
                                            .finish_success(
                                                provider,
                                                app_type_str,
                                                used_half_open_permit,
                                                forwarded,
                                                signature_retry_codex_upstream_format,
                                            )
                                            .await);
                                    }
                                    Err(retry_err) => {
                                        log::warn!(
                                            "[{app_type_str}] [RECT-003] 整流重试仍失败: {retry_err}"
                                        );
                                        if let Some(err) = self
                                            .handle_rectifier_retry_failure(
                                                retry_err,
                                                provider,
                                                app_type_str,
                                                used_half_open_permit,
                                                "整流",
                                                &mut last_error,
                                                &mut last_provider,
                                            )
                                            .await
                                        {
                                            return Err(err);
                                        }
                                        continue;
                                    }
                                }
                            }
                        }
                    }

                    // Detect whether the budget rectifier needs to be triggered
                    // (Claude/ClaudeAuth providers only)
                    if is_anthropic_provider {
                        let error_message = extract_error_message(&e);
                        if should_rectify_thinking_budget(
                            error_message.as_deref(),
                            &self.rectifier_config,
                        ) {
                            // Already retried: return the error directly (non-retryable client
                            // error)
                            if budget_rectifier_retried {
                                log::warn!(
                                    "[{app_type_str}] [RECT-013] budget 整流器已触发过，不再重试"
                                );
                                return Err(self
                                    .finish_neutral_failure(
                                        e,
                                        provider,
                                        app_type_str,
                                        used_half_open_permit,
                                    )
                                    .await);
                            }

                            let budget_rectified = rectify_thinking_budget(&mut provider_body);
                            if !budget_rectified.applied {
                                log::warn!(
                                    "[{app_type_str}] [RECT-014] budget 整流器触发但无可整流内容，不做无意义重试"
                                );
                                return Err(self
                                    .finish_neutral_failure(
                                        e,
                                        provider,
                                        app_type_str,
                                        used_half_open_permit,
                                    )
                                    .await);
                            }

                            log::info!(
                                "[{}] [RECT-010] thinking budget 整流器触发, before={:?}, after={:?}",
                                app_type_str,
                                budget_rectified.before,
                                budget_rectified.after
                            );

                            let _ = std::mem::replace(&mut budget_rectifier_retried, true);

                            // Retry with the same provider (not counted by the circuit breaker)
                            let mut budget_retry_codex_upstream_format = None;
                            match self
                                .forward(
                                    app_type,
                                    &method,
                                    provider,
                                    endpoint,
                                    &provider_body,
                                    &headers,
                                    &extensions,
                                    adapter.as_ref(),
                                    &mut budget_retry_codex_upstream_format,
                                )
                                .await
                            {
                                Ok(forwarded) => {
                                    log::info!("[{app_type_str}] [RECT-011] budget 整流重试成功");
                                    return Ok(self
                                        .finish_success(
                                            provider,
                                            app_type_str,
                                            used_half_open_permit,
                                            forwarded,
                                            budget_retry_codex_upstream_format,
                                        )
                                        .await);
                                }
                                Err(retry_err) => {
                                    log::warn!(
                                        "[{app_type_str}] [RECT-012] budget 整流重试仍失败: {retry_err}"
                                    );
                                    if let Some(err) = self
                                        .handle_rectifier_retry_failure(
                                            retry_err,
                                            provider,
                                            app_type_str,
                                            used_half_open_permit,
                                            "budget 整流",
                                            &mut last_error,
                                            &mut last_provider,
                                        )
                                        .await
                                    {
                                        return Err(err);
                                    }
                                    continue;
                                }
                            }
                        }
                    }

                    if signature_rectifier_non_retryable_client_error {
                        return Err(self
                            .finish_neutral_failure(
                                e,
                                provider,
                                app_type_str,
                                used_half_open_permit,
                            )
                            .await);
                    }

                    // Classify the error first to decide whether it counts toward provider
                    // health.
                    // NonRetryable / ClientAbort are client-level errors that any provider would
                    // reject, and must not pollute the circuit breaker or the database health
                    // (same semantics as release_permit_neutral).
                    let category = self.categorize_proxy_error(&e, provider);

                    match category {
                        ErrorCategory::Retryable => {
                            // Retryable: a real provider fault → record the failure and update
                            // circuit breaker/DB health
                            self.record_provider_failure(
                                provider,
                                app_type_str,
                                used_half_open_permit,
                                &e,
                                format!("Provider {} 失败: {}", provider.name, e),
                            )
                            .await;

                            let (log_code, log_message) = build_retryable_failure_log(
                                &provider.name,
                                attempted_providers,
                                providers.len(),
                                &e,
                            );
                            log::warn!("[{app_type_str}] [{log_code}] {log_message}");

                            last_error = Some(e);
                            last_provider = Some(provider.clone());
                            // Go on to try the next provider
                            continue;
                        }
                        ErrorCategory::NonRetryable | ErrorCategory::ClientAbort => {
                            // Non-retryable: client-level error or client disconnect → don't
                            // pollute health, only release the HalfOpen permit
                            return Err(self
                                .finish_neutral_failure(
                                    e,
                                    provider,
                                    app_type_str,
                                    used_half_open_permit,
                                )
                                .await);
                        }
                    }
                }
            }
        }

        if attempted_providers == 0 {
            // The providers list is not empty but the circuit breaker rejected all of them
            // (typically: the HalfOpen probe slot is taken)
            self.record_failed_request("所有供应商暂时不可用（熔断器限制）".to_string())
                .await;
            return Err(ForwardError {
                error: ProxyError::NoAvailableProvider,
                provider: None,
            });
        }

        // All providers failed
        self.record_failed_request("所有供应商都失败".to_string())
            .await;

        if let Some((log_code, log_message)) =
            build_terminal_failure_log(attempted_providers, providers.len(), last_error.as_ref())
        {
            log::warn!("[{app_type_str}] [{log_code}] {log_message}");
        }

        Err(ForwardError {
            error: last_error.unwrap_or(ProxyError::MaxRetriesExceeded),
            provider: last_provider,
        })
    }

    /// Forward a single request (using the adapter)
    ///
    /// On success returns `(response, claude_api_format, outbound_model)`, where `outbound_model`
    /// is the model name finally sent upstream (after all mapping/rewriting).
    /// `codex_upstream_format_out` records the Codex upstream format actually chosen this time: on
    /// success it is handed to `finish_success`, on failure it is used for the rectification
    /// decision (Copilot picks the protocol per model each time, so it can't be inferred from
    /// static config).
    #[allow(clippy::too_many_arguments)]
    async fn forward(
        &self,
        app_type: &AppType,
        method: &http::Method,
        provider: &Provider,
        endpoint: &str,
        body: &Value,
        headers: &axum::http::HeaderMap,
        extensions: &Extensions,
        adapter: &dyn ProviderAdapter,
        codex_upstream_format_out: &mut Option<CodexUpstreamFormat>,
    ) -> Result<(ProxyResponse, Option<String>, Option<String>), ProxyError> {
        *codex_upstream_format_out = None;
        // Extract base_url using the adapter
        let mut base_url = adapter.extract_base_url(provider)?;

        let is_full_url = provider
            .meta
            .as_ref()
            .and_then(|meta| meta.is_full_url)
            .unwrap_or(false)
            && !provider.is_codex_oauth()
            && !provider.is_xai_oauth()
            && !provider.is_github_copilot();

        // The GitHub Copilot API uses /chat/completions (without the /v1 prefix)
        let is_copilot = is_managed_copilot_request(app_type, provider, &base_url);

        // Codex upstream conversion mode — computed early because the [1m]-suffix strip
        // below must be skipped on the Anthropic path (the marker has to survive to
        // catalog matching and to the transform's own strip+beta detection).
        let mut codex_responses_to_chat = matches!(app_type, AppType::Codex | AppType::GrokBuild)
            && super::providers::should_convert_codex_responses_to_chat(provider, endpoint);
        let mut codex_responses_to_anthropic =
            matches!(app_type, AppType::Codex | AppType::GrokBuild)
                && super::providers::should_convert_codex_responses_to_anthropic(
                    provider, endpoint,
                );
        let mut copilot_endpoint_override: Option<String> = None;
        let codex_official_auth_passthrough = matches!(app_type, AppType::Codex)
            && super::providers::is_codex_official_provider(provider);
        let codex_stack_request = self.stack_request && matches!(app_type, AppType::Codex);

        if codex_official_auth_passthrough {
            let (expected_chatgpt_account_id, managed_session_matches) = match provider
                .meta
                .as_ref()
                .and_then(|meta| meta.managed_account_id_for("codex_oauth"))
            {
                Some(local_account_id) => {
                    let app_handle = self.app_handle.as_ref().ok_or_else(|| {
                        ProxyError::AuthError("Codex OAuth 认证不可用（无 AppHandle）".to_string())
                    })?;
                    let codex_state = app_handle.state::<CodexOAuthState>();
                    let chatgpt_account_id = codex_state
                        .0
                        .chatgpt_account_id_for_account(&local_account_id)
                        .await
                        .map_err(|error| {
                            ProxyError::AuthError(format!("Codex OAuth 账号解析失败: {error}"))
                        })?;
                    let session_matches = match codex_bearer_access_token(headers) {
                        Some(access_token) => {
                            crate::codex_config::codex_live_auth_matches_managed_request(
                                &local_account_id,
                                access_token,
                            )
                            .map_err(|error| {
                                ProxyError::AuthError(format!("Codex OAuth 会话校验失败: {error}"))
                            })?
                        }
                        None => false,
                    };
                    (Some(chatgpt_account_id), Some(session_matches))
                }
                None => (None, None),
            };
            validate_codex_official_authorization(
                headers,
                provider,
                expected_chatgpt_account_id.as_deref(),
                managed_session_matches,
            )?;
        }

        // Apply model mapping (independent of format conversion).
        // Claude Desktop proxy mode must first map the Desktop-visible claude-* route to the real
        // upstream model name, and an unknown route must error directly instead of falling back
        // to a default model.
        let mapped_body = if crate::mode::stack::uses_desktop_ids(app_type) {
            if self.keeps_resolved_model() {
                // Aggregation request: the model name is already the upstream name and can't be
                // found in the route table.
                crate::claude_desktop_config::finish_stack_request_body(body.clone(), provider)
            } else {
                crate::claude_desktop_config::map_proxy_request_model(body.clone(), provider)
                    .map_err(|e| ProxyError::InvalidRequest(e.to_string()))?
            }
        } else if self.keeps_resolved_model() {
            body.clone()
        } else {
            let (mapped_body, _original_model, _mapped_model) =
                super::model_mapper::apply_model_mapping(body.clone(), provider);
            mapped_body
        };

        // Match CCH: no proactive thinking rewrite before the request (only the compatibility
        // entry point is kept)
        let mut mapped_body = normalize_thinking_type(mapped_body);
        let is_copilot_codex_responses = matches!(app_type, AppType::Codex)
            && is_copilot
            && super::providers::is_codex_responses_endpoint(endpoint);
        let is_copilot_claude_body = is_copilot && !matches!(app_type, AppType::Codex);

        // The OpenCode gateway wants a stable per-conversation session id (see the
        // injection site below). It has to be derived here: `mapped_body` is moved
        // by the format conversion further down.
        //
        // Only that upstream consumes it, and only when the client neither sent
        // `x-opencode-session` nor supplied a session id, so guard the work: the
        // digest serialises the system prompt plus the first user message, which
        // routinely carry files and images and can reach megabytes. The host check
        // uses `base_url` - none of the URL-construction branches below rewrites the
        // authority (the only one that replaces the host wholesale is Copilot's
        // dynamic endpoint, which points at GitHub, never opencode.ai).
        let base_url_host = base_url
            .parse::<http::Uri>()
            .ok()
            .and_then(|u| u.authority().map(|a| a.to_string()));

        // Claude Code announces tools that appear mid-session with
        // tool_addition/tool_removal blocks; only Anthropic reads them.
        if matches!(
            app_type,
            AppType::Claude | AppType::ClaudeDesktop | AppType::ClaudeScience
        ) && !super::tool_changes::upstream_reads_tool_changes(base_url_host.as_deref())
            && super::tool_changes::inline_tool_changes(&mut mapped_body)
        {
            log::info!("[{}] inlined mid-session tool changes for a non-Anthropic upstream", app_type.as_str());
        }

        let opencode_conversation_fingerprint = if !self.session_client_provided
            && !headers.contains_key("x-opencode-session")
            && native_session_header(headers).is_none()
            && is_opencode_upstream(base_url_host.as_deref())
        {
            conversation_fingerprint(&mapped_body)
        } else {
            None
        };

        // Grok Build exposes a stable client-side model profile in config.toml.
        // Route requests to the provider's real upstream model before applying
        // the optional Responses -> Chat/Anthropic bridge.
        if matches!(app_type, AppType::GrokBuild) {
            super::providers::apply_codex_upstream_model(provider, &mut mapped_body);
        }

        if is_copilot_claude_body {
            mapped_body =
                super::providers::copilot_model_map::apply_copilot_model_normalization(mapped_body);
            self.apply_copilot_live_model_resolution(provider, &mut mapped_body)
                .await;
            // Strip the [1M] context marker after Copilot normalization/resolve.
            // A user's mapped value (e.g. "gpt-5.6-sol[1M]") carries [1M] as a
            // Claude Code context-capability declaration that upstream APIs reject
            // as part of the model name. The preceding normalization step already
            // rewrites claude-xxx[1M] into the "-1m" dash form Copilot accepts, and
            // the strip helper only touches the "[1m]" bracket form, so "-1m"
            // variants pass through unchanged.
            mapped_body =
                super::model_mapper::strip_one_m_suffix_for_upstream_from_body(mapped_body);
        } else if !is_copilot_codex_responses && !codex_responses_to_anthropic {
            // Skip on the Codex→Anthropic path: stripping [1m] here would break both the
            // model-catalog match (apply_codex_upstream_model) and the transform's own
            // strip+`context-1m` beta detection. The marker is stripped later, on the
            // final anthropic_body.
            mapped_body =
                super::model_mapper::strip_one_m_suffix_for_upstream_from_body(mapped_body);
        }

        // --- Copilot optimizer: classification + request body optimization (runs before format
        //  conversion) ---
        // Note: the deterministic ID is computed here too, because mapped_body is moved during
        // format conversion
        //
        // Execution order (matching copilot-api):
        //   1. First classify on the original body (keeps tool_result semantics, so it isn't
        //      misjudged as user)
        //   2. Then clean up orphaned tool_result (prevents upstream API errors)
        //   3. Then merge tool_result + text (reduces premium billing)
        let run_copilot_optimizer = is_copilot_claude_body && self.copilot_optimizer_config.enabled;
        let copilot_request_context = if run_copilot_optimizer {
            // 1. Classify on the original body: must run before cleanup/merging.
            //    An orphaned tool_result still keeps the tool_result type, so classification
            //    correctly identifies it as agent
            let has_anthropic_beta = headers.contains_key("anthropic-beta");
            let classification = super::copilot_optimizer::classify_request(
                &mapped_body,
                has_anthropic_beta,
                self.copilot_optimizer_config.compact_detection,
                self.copilot_optimizer_config.subagent_detection,
            );

            log::debug!(
                "[Copilot] 优化器分类: initiator={}, is_warmup={}, is_compact={}, is_subagent={}",
                classification.initiator,
                classification.is_warmup,
                classification.is_compact,
                classification.is_subagent
            );

            // 2. Orphaned tool_result cleanup: clean only after classification is done.
            //    Prevents the upstream API from erroring on a mismatched tool_result and causing
            //    retries/duplicate billing
            mapped_body = super::copilot_optimizer::sanitize_orphan_tool_results(mapped_body);

            // 3. Tool result merging: turn [tool_result, text] into [tool_result(containing
            //    text)]
            if self.copilot_optimizer_config.tool_result_merging {
                mapped_body = super::copilot_optimizer::merge_tool_results(mapped_body);
            }

            // 3.5. Proactively strip thinking blocks: Copilot goes through an OpenAI-compatible
            //   endpoint that doesn't recognize them.
            //      Avoids the rectifier retrying reactively after the upstream rejects them (the
            //      first request has already consumed quota)
            if self.copilot_optimizer_config.strip_thinking {
                mapped_body = super::copilot_optimizer::strip_thinking_blocks(mapped_body);
            }

            // 4. Warmup downgrade to a small model
            if self.copilot_optimizer_config.warmup_downgrade && classification.is_warmup {
                log::info!(
                    "[Copilot] Warmup 请求降级到模型: {}",
                    self.copilot_optimizer_config.warmup_model
                );
                mapped_body["model"] =
                    serde_json::json!(&self.copilot_optimizer_config.warmup_model);
            }

            // Precompute the deterministic Request ID (before body is moved).
            // Session extraction priority (matching session.rs extract_from_metadata):
            //   1. the _session_ suffix in metadata.user_id
            //   2. metadata.session_id (direct field)
            //   3. raw metadata.user_id (whole string fallback)
            //   4. x-session-id header
            let metadata = body.get("metadata");
            let session_id = metadata
                .and_then(|m| m.get("user_id"))
                .and_then(|v| v.as_str())
                .and_then(super::session::parse_session_from_user_id)
                .or_else(|| {
                    metadata
                        .and_then(|m| m.get("session_id"))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                })
                .or_else(|| {
                    metadata
                        .and_then(|m| m.get("user_id"))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                })
                .or_else(|| {
                    headers
                        .get("x-session-id")
                        .and_then(|v| v.to_str().ok())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                })
                .unwrap_or_default();
            let det_request_id = if self.copilot_optimizer_config.deterministic_request_id {
                Some(super::copilot_optimizer::deterministic_request_id(
                    &mapped_body,
                    &session_id,
                ))
            } else {
                None
            };

            // Derive a stable interaction ID from the session ID (shared by the same main
            // conversation)
            let interaction_id =
                super::copilot_optimizer::deterministic_interaction_id(&session_id);

            Some(CopilotRequestContext {
                classification,
                request_id: det_request_id,
                interaction_id,
            })
        } else {
            self.codex_copilot_request_context(is_copilot_codex_responses, &mapped_body)
        };

        // Codex always speaks Responses to the local proxy. Resolve the final
        // Copilot model after every model rewrite, then select only a protocol
        // that the model advertises. Messages is intentionally not supported
        // on the Codex bridge. Only auto mode may fall back from Responses to Chat.
        if is_copilot_codex_responses {
            let api_format = CodexCopilotApiFormat::from_meta(provider.meta.as_ref());
            let resolved = self
                .resolve_codex_copilot_model(provider, &mapped_body, api_format)
                .await?;
            let transport = apply_codex_copilot_model(&mut mapped_body, resolved, api_format)?;
            copilot_endpoint_override = Some(transport.endpoint);
            codex_responses_to_chat = matches!(transport.protocol, CopilotProtocol::Chat);
            codex_responses_to_anthropic = false;
        }

        let codex_upstream_format = if matches!(app_type, AppType::Codex | AppType::GrokBuild)
            && super::providers::is_codex_responses_endpoint(endpoint)
        {
            Some(if codex_responses_to_anthropic {
                CodexUpstreamFormat::Anthropic
            } else if codex_responses_to_chat {
                CodexUpstreamFormat::ChatCompletions
            } else {
                CodexUpstreamFormat::NativeResponses
            })
        } else {
            None
        };
        *codex_upstream_format_out = codex_upstream_format;

        // GitHub Copilot dynamic endpoint routing.
        // Get the cached API endpoint from CopilotAuthManager (supports non-default endpoints
        // such as enterprise editions)
        if is_copilot && !is_full_url {
            if let Some(app_handle) = &self.app_handle {
                let copilot_state = app_handle.state::<CopilotAuthState>();
                let copilot_auth = copilot_state.0.read().await;

                // Get the associated GitHub account ID from provider.meta
                let account_id = provider
                    .meta
                    .as_ref()
                    .and_then(|m| m.managed_account_id_for("github_copilot"));

                let dynamic_endpoint = match &account_id {
                    Some(id) => copilot_auth.get_api_endpoint(id).await,
                    None => copilot_auth.get_default_api_endpoint().await,
                };

                // Only replace when the dynamic endpoint differs from the current base_url
                if dynamic_endpoint != base_url {
                    log::debug!(
                        "[Copilot] 使用动态 API endpoint: {} (原: {})",
                        dynamic_endpoint,
                        base_url
                    );
                    base_url = dynamic_endpoint;
                }
            }
        }
        let resolved_claude_api_format = if adapter.name() == "Claude" {
            Some(
                self.resolve_claude_api_format(provider, &mapped_body, is_copilot)
                    .await,
            )
        } else {
            None
        };
        if adapter.name() == "Claude" {
            if let Some(api_format) = resolved_claude_api_format.as_deref() {
                super::providers::normalize_anthropic_messages_for_provider(
                    &mut mapped_body,
                    provider,
                    api_format,
                );
                self.apply_media_prevention(&mut mapped_body, provider);
            }
        }
        let needs_transform = match resolved_claude_api_format.as_deref() {
            Some(api_format) => super::providers::claude_api_format_needs_transform(api_format),
            None => adapter.needs_transform(provider),
        };
        // Codex → Anthropic: Claude Code emulation is off by default and only
        // enabled when the user explicitly turns it on in the UI, so requests can
        // pass a gateway's "Claude Code only" fingerprint check (User-Agent /
        // anthropic-beta / x-app / system prompt first line). Defaulting to off
        // avoids leaking the Claude Code fingerprint and identity prompt to
        // general-purpose gateways.
        let codex_impersonate_claude_code = codex_responses_to_anthropic
            && provider
                .meta
                .as_ref()
                .and_then(|meta| meta.impersonate_claude_code)
                == Some(true);
        let (effective_endpoint, passthrough_query) =
            if let Some(copilot_endpoint) = copilot_endpoint_override.as_deref() {
                rewrite_codex_endpoint_for_copilot(endpoint, copilot_endpoint)
            } else if codex_responses_to_chat {
                rewrite_codex_responses_endpoint_to_chat(endpoint)
            } else if codex_responses_to_anthropic {
                rewrite_codex_responses_endpoint_to_anthropic(endpoint)
            } else if needs_transform && adapter.name() == "Claude" {
                let api_format = resolved_claude_api_format
                    .as_deref()
                    .unwrap_or_else(|| super::providers::get_claude_api_format(provider));
                rewrite_claude_transform_endpoint(endpoint, api_format, is_copilot, &mapped_body)
            } else {
                (
                    endpoint.to_string(),
                    split_endpoint_and_query(endpoint)
                        .1
                        .map(ToString::to_string),
                )
            };

        let codex_chat_base_is_full_endpoint =
            codex_responses_to_chat && base_url_is_full_endpoint(&base_url, "/chat/completions");

        // Defensive fallback mirroring `codex_chat_base_is_full_endpoint`: if a user pastes
        // a base URL already ending in the Anthropic `/v1/messages` endpoint but leaves the
        // "full URL" switch off, treat it as a full endpoint so we don't double-append
        // `/v1/messages` (→ `.../v1/messages/v1/messages`, a non-retryable 400). Matches the
        // exact endpoint suffix, so prefixed gateways like `.../api/v1/messages` are covered.
        let codex_anthropic_base_is_full_endpoint =
            codex_responses_to_anthropic && base_url_is_full_endpoint(&base_url, "/v1/messages");

        let codex_standalone_endpoint = matches!(app_type, AppType::Codex)
            .then(|| CodexStandaloneEndpoint::from_effective_endpoint(&effective_endpoint))
            .flatten();
        let is_copilot_unversioned_endpoint = is_copilot
            && matches!(
                split_endpoint_and_query(&effective_endpoint).0,
                "/chat/completions" | "/responses" | "/responses/compact"
            );

        let url = if matches!(resolved_claude_api_format.as_deref(), Some("gemini_native")) {
            super::gemini_url::resolve_gemini_native_url(
                &base_url,
                &effective_endpoint,
                is_full_url,
            )
        } else if is_full_url {
            if let Some(endpoint) = codex_standalone_endpoint {
                rewrite_codex_standalone_full_url(
                    &base_url,
                    passthrough_query.as_deref(),
                    endpoint,
                )?
            } else {
                append_query_to_full_url(&base_url, passthrough_query.as_deref())
            }
        } else if let Some(endpoint) = codex_standalone_endpoint
            .filter(|endpoint| endpoint.base_url_is_source_endpoint(&base_url))
        {
            // Same tolerance as `codex_chat_base_is_full_endpoint` below: a base URL
            // pasted as a complete endpoint with the full-URL switch off would
            // otherwise become `.../chat/completions/images/generations`.
            rewrite_codex_standalone_full_url(&base_url, passthrough_query.as_deref(), endpoint)?
        } else if codex_chat_base_is_full_endpoint || codex_anthropic_base_is_full_endpoint {
            append_query_to_full_url(&base_url, passthrough_query.as_deref())
        } else if is_copilot_unversioned_endpoint {
            build_copilot_unversioned_url(&base_url, &effective_endpoint)
        } else {
            adapter.build_url(&base_url, &effective_endpoint)
        };

        // Record the mapped outbound model name (at this point mapped_body has completed takeover
        // mapping / [1m] stripping / Copilot normalization). If the body still has a model field
        // after format conversion it is refreshed and overwritten below; for formats like
        // gemini_native where the model is in the URL, the pre-conversion true value here is
        // kept.
        let mut outbound_model = mapped_body
            .get("model")
            .and_then(|m| m.as_str())
            .filter(|m| !m.is_empty())
            .map(str::to_string);

        // Codex→Anthropic: when the model name carries the [1m] marker, strip the
        // suffix and add the context-1m beta header.
        let mut codex_anthropic_one_m = false;

        // Convert the request body (if needed)
        let mut request_body = if codex_responses_to_chat {
            let mut mapped_body = mapped_body;
            let explicit_prompt_cache_key = mapped_body
                .get("prompt_cache_key")
                .and_then(|value| value.as_str())
                .map(ToString::to_string);
            let restored = self
                .codex_chat_history
                .enrich_request(&mut mapped_body)
                .await;
            if restored > 0 {
                log::debug!(
                    "[Codex] Restored or enriched {restored} cached function call item(s) for Chat upstream"
                );
            }
            if !self.keeps_resolved_model() && !is_copilot_codex_responses {
                super::providers::apply_codex_chat_upstream_model(provider, &mut mapped_body);
            }
            let reasoning_config =
                super::providers::resolve_codex_chat_reasoning_config(provider, &mapped_body);
            let mut chat_body = super::providers::transform_codex_chat::responses_to_chat_completions_with_reasoning(
                mapped_body,
                reasoning_config.as_ref(),
            )?;
            super::providers::inject_codex_chat_prompt_cache_key(
                provider,
                &mut chat_body,
                explicit_prompt_cache_key.as_deref(),
                self.session_client_provided
                    .then_some(self.session_id.as_str()),
            );
            chat_body
        } else if codex_responses_to_anthropic {
            let mut mapped_body = mapped_body;
            if !self.keeps_resolved_model() {
                super::providers::apply_codex_upstream_model(provider, &mut mapped_body);
            }
            // Per-provider output ceiling override. Codex does not forward its
            // `model_max_output_tokens` in the request body, so honor the value
            // configured on the provider here — it takes precedence over any
            // request-supplied `max_output_tokens` and over the default below.
            // Injecting it into the body (rather than overriding after transform)
            // lets the thinking-budget clamp size its headroom against the real
            // ceiling too. Kept per-provider to avoid a global large default that
            // would 400 on low-output-ceiling gateways.
            if let Some(max_out) = provider
                .meta
                .as_ref()
                .and_then(|meta| meta.max_output_tokens)
                .filter(|v| *v > 0)
            {
                mapped_body["max_output_tokens"] = Value::from(max_out);
            }
            // Anthropic requires max_tokens; fall back to this default only when the
            // Codex request omits max_output_tokens (rare — Codex normally sends it).
            // Kept conservative so a low-output-ceiling model or relay does not hard-400
            // on the fallback (a too-high default 400s and is non-retryable); 8192 is
            // accepted by every current Claude model and virtually all gateways. The
            // transform clamps any thinking budget below this value.
            const DEFAULT_CODEX_ANTHROPIC_MAX_TOKENS: u64 = 8192;
            let mut anthropic_body =
                super::providers::transform_codex_anthropic::responses_request_to_anthropic(
                    mapped_body,
                    DEFAULT_CODEX_ANTHROPIC_MAX_TOKENS,
                )?;
            // Handle the 1M-context marker [1m]: strip the model-name suffix (the
            // gateway doesn't recognize it) and set the flag so the beta header is
            // added. apply_codex_upstream_model may have just written back a model
            // name carrying [1m] from the provider config, so strip it once more on
            // the final body here.
            if let Some(model) = anthropic_body.get("model").and_then(|v| v.as_str()) {
                let stripped = super::model_mapper::strip_one_m_suffix_for_upstream(model);
                if stripped != model {
                    codex_anthropic_one_m = true;
                    anthropic_body["model"] = Value::String(stripped.to_string());
                }
            }
            if codex_impersonate_claude_code {
                prepend_claude_code_system_prompt(&mut anthropic_body);
            }
            // Enable Anthropic prompt caching (no beta header required). Reuse the
            // configured TTL rather than silently forcing 5m on this conversion path.
            // otherwise system/tools/history are re-sent at full price every round,
            // inflating cost and first-token latency. The injector handles the
            // string→array `system` conversion and the new-breakpoint budget.
            super::cache_injector::inject(
                &mut anthropic_body,
                &codex_anthropic_cache_config(&self.optimizer_config),
            );
            anthropic_body
        } else if needs_transform {
            if adapter.name() == "Claude" {
                let api_format = resolved_claude_api_format
                    .as_deref()
                    .unwrap_or_else(|| super::providers::get_claude_api_format(provider));
                let mut mapped_body = mapped_body;
                // The mapped model name no longer carries the "thinking still on by default when
                // thinking is omitted" semantics (5.x Fable / Mythos / Opus / Sonnet), so fill in
                // an explicit adaptive based on the client's original model, so that the effort
                // conversion doesn't treat it as off.
                if matches!(api_format, "openai_chat" | "openai_responses") {
                    super::providers::transform::make_default_adaptive_thinking_explicit(
                        &mut mapped_body,
                        body.get("model").and_then(|m| m.as_str()),
                    );
                }
                super::providers::transform_claude_request_for_api_format(
                    mapped_body,
                    provider,
                    api_format,
                    self.session_client_provided
                        .then_some(self.session_id.as_str()),
                    Some(self.gemini_shadow.as_ref()),
                )?
            } else {
                adapter.transform_request(mapped_body, provider)?
            }
        } else {
            mapped_body
        };

        // Codex remote compaction, and state left in the same thread by other providers' turns
        // (see `codex_compaction`).
        // Chat / Anthropic conversion handles it in the converter; this covers the two
        // pass-through upstreams: for the official one, remove entries produced by MultiClaude
        // that the official side is certain to reject; for native Responses third parties, turn
        // the compaction trigger and the MultiClaude-wrapped compaction summary into ordinary
        // messages. Ciphertext of unidentifiable origin is sent as is, and if rejected it is
        // handled by `opaque_state_rectifier`. When the request has none of these entries it is
        // unchanged byte for byte.
        if matches!(app_type, AppType::Codex)
            && !codex_responses_to_chat
            && !codex_responses_to_anthropic
        {
            if codex_official_auth_passthrough {
                if super::providers::codex_compaction::scrub_ccswitch_state_for_official(
                    &mut request_body,
                ) {
                    log::debug!(
                        "[Codex] Scrubbed third-party turn state before the official upstream (provider={})",
                        provider.id
                    );
                }
            } else if super::providers::codex_compaction::prepare_native_third_party_request(
                &mut request_body,
            ) {
                log::debug!(
                    "[Codex] Rewrote compaction items for a native Responses upstream (provider={})",
                    provider.id
                );
            }
        }

        // Native Responses passthrough to a strict third-party gateway (xAI).
        // One gate so rebase conflicts stay here plus the isolate file, not
        // scattered across sanitizers. Flatten namespaces first; then apply
        // xAI request rewrites (schema, agent_message, unknown models).
        if matches!(app_type, AppType::Codex | AppType::GrokBuild)
            && !codex_responses_to_chat
            && !codex_responses_to_anthropic
            && super::providers::provider_needs_responses_namespace_flatten(provider)
        {
            if super::providers::transform_codex_responses_namespace::flatten_request_namespaces(
                &mut request_body,
            )? {
                log::debug!(
                    "[Codex] Flattened namespace tools for native Responses upstream (provider={})",
                    provider.id
                );
            }
            // Stack requests only get field compatibility.
            let upstream_model = if self.keeps_resolved_model() {
                None
            } else {
                super::providers::codex_provider_upstream_model(provider)
            };
            super::providers::transform_codex_responses_xai_sanitize::apply_xai_native_responses_request_compat(
                &mut request_body,
                &provider.id,
                upstream_model.as_deref(),
                &provider.settings_config,
            );
        }

        // Stack request sent to a native Responses upstream that rejects hosted `web_search`:
        // remove that tool, the same thing as Chat and Anthropic conversion dropping hosted
        // tools. Applies only to Stack requests and only to upstreams on the list; routing
        // requests and other Stack requests are unchanged byte for byte.
        if codex_stack_request && !codex_responses_to_chat && !codex_responses_to_anthropic {
            let request_model = request_body
                .get("model")
                .and_then(|model| model.as_str())
                .map(str::to_string);
            if super::providers::codex_stack_upstream_rejects_web_search(
                provider,
                request_model.as_deref(),
            ) && super::providers::strip_codex_hosted_web_search(&mut request_body)
            {
                log::debug!(
                    "[Codex] Dropped hosted web_search for a stacked model (provider={})",
                    provider.id
                );
            }
        }

        // Moonshot / Kimi Chat Completions reject `$ref` nodes that carry sibling
        // keywords, which Codex Desktop's built-in tool schemas do (#6867). Move
        // each such `$ref` into `allOf` for that upstream only; every other
        // provider keeps byte-identical tool schemas (prompt-cache prefix intact).
        if codex_responses_to_chat
            && super::providers::transform_codex_chat_moonshot_schema::upstream_requires_ref_sibling_all_of(
                &base_url,
            )
        {
            let rewritten =
                super::providers::transform_codex_chat_moonshot_schema::wrap_ref_siblings_in_chat_tools(
                    &mut request_body,
                );
            if rewritten > 0 {
                log::debug!(
                    "[Codex] Moved `$ref` siblings into allOf for {rewritten} tool schema(s) (Moonshot upstream, provider={})",
                    provider.id
                );
            }
        }

        if matches!(app_type, AppType::Codex | AppType::GrokBuild) {
            self.apply_media_prevention(&mut request_body, provider);
        }

        // Filter private parameters (fields starting with `_`) to prevent internal information
        // leaking upstream.
        // By default use an empty allowlist and filter all fields with the _ prefix
        let mut filtered_body = prepare_upstream_request_body(request_body);
        if !is_copilot {
            if let Some(overrides) = provider
                .meta
                .as_ref()
                .and_then(|meta| meta.local_proxy_request_overrides.as_ref())
            {
                if apply_local_proxy_body_overrides(&mut filtered_body, overrides) {
                    filtered_body = prepare_upstream_request_body(filtered_body);
                }
            }
        }
        // Refresh the true value after the outbound body is finalized (covers the Codex chat
        // upstream model override and model rewrites in the conversion layer)
        if let Some(m) = filtered_body
            .get("model")
            .and_then(|m| m.as_str())
            .filter(|m| !m.is_empty())
        {
            outbound_model = Some(m.to_string());
        }
        log_prompt_cache_trace(
            app_type,
            provider,
            &effective_endpoint,
            resolved_claude_api_format.as_deref(),
            &filtered_body,
            self.session_client_provided,
        );
        let request_is_streaming =
            is_streaming_request(&effective_endpoint, &filtered_body, headers);
        let force_identity_encoding = needs_transform
            || codex_responses_to_chat
            || codex_responses_to_anthropic
            || request_is_streaming;

        // ChatGPT-Account-Id that Codex OAuth needs to inject (filled in while fetching the
        // dynamic token)
        let mut codex_oauth_account_id: Option<String> = None;
        let mut should_send_codex_oauth_session_headers = false;

        // Get the auth headers (prepared in advance for inline replacement), while keeping the
        // exact auth material used only for log redaction. The actual logs never output these
        // values.
        let mut log_secrets: Vec<String> = Vec::new();
        let mut auth_headers = if let Some(mut auth) = adapter.extract_auth(provider) {
            // GitHub Copilot special handling: get the real token from CopilotAuthManager
            if auth.strategy == AuthStrategy::GitHubCopilot {
                if let Some(app_handle) = &self.app_handle {
                    let copilot_state = app_handle.state::<CopilotAuthState>();
                    let copilot_auth: tokio::sync::RwLockReadGuard<'_, CopilotAuthManager> =
                        copilot_state.0.read().await;

                    // Get the associated GitHub account ID from provider.meta (multi-account
                    // support)
                    let account_id = provider
                        .meta
                        .as_ref()
                        .and_then(|m| m.managed_account_id_for("github_copilot"));

                    // Get the token for that account ID (backward compatible: use the first
                    // account when there is no account ID)
                    let token_result = match &account_id {
                        Some(id) => {
                            log::debug!("[Copilot] 使用指定账号 {id} 获取 token");
                            copilot_auth.get_valid_token_for_account(id).await
                        }
                        None => {
                            log::debug!("[Copilot] 使用默认账号获取 token");
                            copilot_auth.get_valid_token().await
                        }
                    };

                    match token_result {
                        Ok(token) => {
                            auth = AuthInfo::new(token, AuthStrategy::GitHubCopilot);
                            log::debug!(
                                "[Copilot] 成功获取 Copilot token (account={})",
                                account_id.as_deref().unwrap_or("default")
                            );
                        }
                        Err(e) => {
                            log::error!(
                                "[Copilot] 获取 Copilot token 失败 (account={}): {e}",
                                account_id.as_deref().unwrap_or("default")
                            );
                            return Err(ProxyError::AuthError(format!(
                                "GitHub Copilot 认证失败: {e}"
                            )));
                        }
                    }
                } else {
                    log::error!("[Copilot] AppHandle 不可用");
                    return Err(ProxyError::AuthError(
                        "GitHub Copilot 认证不可用（无 AppHandle）".to_string(),
                    ));
                }
            }

            // Codex OAuth special handling: get the real access_token from CodexOAuthManager
            if auth.strategy == AuthStrategy::CodexOAuth {
                if let Some(app_handle) = &self.app_handle {
                    let codex_state = app_handle.state::<CodexOAuthState>();
                    let codex_auth = &codex_state.0;

                    // Get the associated ChatGPT account ID from provider.meta
                    let account_id = provider
                        .meta
                        .as_ref()
                        .and_then(|m| m.managed_account_id_for("codex_oauth"));

                    let resolved_account_id = match account_id {
                        Some(id) => Some(id),
                        None => codex_auth.default_account_id().await,
                    };

                    let token_result = match &resolved_account_id {
                        Some(id) => {
                            log::debug!("[CodexOAuth] 使用指定账号 {id} 获取 token");
                            codex_auth.get_valid_token_for_account(id).await
                        }
                        None => {
                            return Err(ProxyError::AuthError(
                                "Codex OAuth 认证失败: 无可用的 ChatGPT 账号".to_string(),
                            ));
                        }
                    };

                    match token_result {
                        Ok(token) => {
                            auth = AuthInfo::new(token, AuthStrategy::CodexOAuth);
                            should_send_codex_oauth_session_headers = true;
                            // The local account ID is only for binding; the request header must
                            // use the upstream workspace ID.
                            codex_oauth_account_id = match resolved_account_id.as_deref() {
                                Some(id) => Some(
                                    codex_auth
                                        .chatgpt_account_id_for_account(id)
                                        .await
                                        .map_err(|e| {
                                            ProxyError::AuthError(format!(
                                                "Codex OAuth 账号解析失败: {e}"
                                            ))
                                        })?,
                                ),
                                None => None,
                            };
                            log::debug!(
                                "[CodexOAuth] 成功获取 access_token (account={})",
                                codex_oauth_account_id.as_deref().unwrap_or("default")
                            );
                        }
                        Err(e) => {
                            log::error!("[CodexOAuth] 获取 access_token 失败: {e}");
                            return Err(ProxyError::AuthError(format!(
                                "Codex OAuth 认证失败: {e}"
                            )));
                        }
                    }
                } else {
                    log::error!("[CodexOAuth] AppHandle 不可用");
                    return Err(ProxyError::AuthError(
                        "Codex OAuth 认证不可用（无 AppHandle）".to_string(),
                    ));
                }
            }

            // xAI OAuth: resolve a managed account token immediately before
            // sending the request. Invalid refresh credentials are persisted as
            // requiring re-authentication by the manager.
            if auth.strategy == AuthStrategy::XaiOAuth {
                if let Some(app_handle) = &self.app_handle {
                    let xai_state = app_handle.state::<XaiOAuthState>();
                    let xai_auth: tokio::sync::RwLockReadGuard<'_, XaiOAuthManager> =
                        xai_state.0.read().await;
                    let account_id = provider
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.managed_account_id_for("xai_oauth"));
                    let token_result = match &account_id {
                        Some(id) => xai_auth.get_valid_token_for_account(id).await,
                        None => xai_auth.get_valid_token().await,
                    };
                    match token_result {
                        Ok(token) => {
                            auth = AuthInfo::new(token, AuthStrategy::XaiOAuth);
                            log::debug!(
                                "[XaiOAuth] 成功获取 access_token (account={})",
                                account_id.as_deref().unwrap_or("default")
                            );
                        }
                        Err(error) => {
                            log::error!("[XaiOAuth] 获取 access_token 失败: {error}");
                            return Err(ProxyError::AuthError(format!(
                                "xAI OAuth 认证失败: {error}"
                            )));
                        }
                    }
                } else {
                    return Err(ProxyError::AuthError(
                        "xAI OAuth 认证不可用（无 AppHandle）".to_string(),
                    ));
                }
            }

            // Anthropic OAuth (1P connection of a claude.ai account): read
            // `~/.claude/.credentials.json` to get the access token, refreshing with
            // refresh_token when expired. No API key needed.
            if auth.strategy == AuthStrategy::AnthropicOAuth {
                match crate::proxy::providers::anthropic_oauth::access_token().await {
                    Ok(token) => {
                        auth = AuthInfo::new(token, AuthStrategy::AnthropicOAuth);
                        log::debug!("[AnthropicOAuth] using claude.ai access token");
                    }
                    Err(error) => {
                        log::error!("[AnthropicOAuth] failed to get access token: {error}");
                        return Err(error);
                    }
                }
            }

            for secret in std::iter::once(&auth.api_key).chain(auth.access_token.iter()) {
                if !secret.is_empty() && !log_secrets.contains(secret) {
                    log_secrets.push(secret.clone());
                }
            }

            adapter.get_auth_headers(&auth)?
        } else {
            Vec::new()
        };

        let codex_oauth_session_headers =
            if should_send_codex_oauth_session_headers && self.session_client_provided {
                build_codex_oauth_session_headers(&self.session_id)
            } else {
                Vec::new()
            };

        // Custom User-Agent: shares parse_custom_user_agent with stream_check / model_fetch,
        // silently ignoring invalid values at runtime (the frontend gives a non-blocking hint at
        // the input and doesn't block saving).
        // The Copilot fingerprint UA cannot be overridden.
        let custom_user_agent = if is_copilot {
            None
        } else {
            provider
                .meta
                .as_ref()
                .and_then(|meta| meta.custom_user_agent_header().ok().flatten())
        };
        // Codex→Anthropic emulation: when there is no custom UA, override Codex's
        // codex_cli_rs UA with the Claude Code UA.
        let custom_user_agent = if custom_user_agent.is_none() && codex_impersonate_claude_code {
            Some(http::HeaderValue::from_static(CLAUDE_CODE_USER_AGENT))
        } else {
            custom_user_agent
        };

        // --- Copilot optimizer: dynamic header injection ---
        if let Some(context) = copilot_request_context {
            context.apply_headers(
                &mut auth_headers,
                self.copilot_optimizer_config.request_classification,
            )?;
        }

        // Copilot fingerprint header names (injected by get_auth_headers, must be deduplicated
        // against the original headers)
        let copilot_fingerprint_headers: &[&str] = if is_copilot {
            &[
                "user-agent",
                "editor-version",
                "editor-plugin-version",
                "copilot-integration-id",
                "x-github-api-version",
                "openai-intent",
                // New headers
                "x-initiator",
                "x-interaction-type",
                "x-interaction-id",
                "x-vscode-user-agent-library-version",
                "x-request-id",
                "x-agent-task-id",
            ]
        } else {
            &[]
        };

        // Precompute the upstream host value (used to replace the host header in place)
        let upstream_host = url
            .parse::<http::Uri>()
            .ok()
            .and_then(|u| u.authority().map(|a| a.to_string()));

        // OpenCode Go places two hard requirements on clients
        // (<https://opencode.ai/docs/go/>); satisfy both, only for its upstream.
        //
        // 1) User-Agent: a client that identifies itself is passed through
        //    untouched (Claude Code, Codex, ...). Only a request that carries no
        //    UA at all gets this fallback - the gateway sits behind Cloudflare and
        //    rejects unidentified clients (403 Access denied; a UA clears it).
        //    The fallback is therefore applied after the header loop, next to the
        //    custom UA. An explicitly configured custom UA still wins.
        let opencode_fallback_user_agent =
            if custom_user_agent.is_none() && is_opencode_upstream(upstream_host.as_deref()) {
                Some(http::HeaderValue::from_static(concat!(
                    "cc-switch/",
                    env!("CARGO_PKG_VERSION")
                )))
            } else {
                None
            };

        // 2) Session header: without `x-opencode-session` the gateway answers
        //    400 MissingSessionID. Pass it through when the client already sends
        //    one, otherwise send the most stable identity we have
        //    (`pick_opencode_session`) - a native client header, the client's
        //    session id, the conversation fingerprint, or the generated id.
        if is_opencode_upstream(upstream_host.as_deref())
            && !headers.contains_key("x-opencode-session")
        {
            let client_id = self
                .session_client_provided
                .then_some(self.session_id.as_str());
            if let Some(session) = pick_opencode_session(
                native_session_header(headers),
                client_id,
                opencode_conversation_fingerprint.as_deref(),
                &self.session_id,
            ) {
                if let Ok(value) = http::HeaderValue::from_str(&session) {
                    auth_headers.push((http::HeaderName::from_static("x-opencode-session"), value));
                }
            }
        }

        let should_send_anthropic_headers = adapter.name() == "Claude"
            && matches!(resolved_claude_api_format.as_deref(), Some("anthropic"));

        // Precompute the anthropic-beta value (Claude only)
        let anthropic_beta_value = if should_send_anthropic_headers {
            const CLAUDE_CODE_BETA: &str = "claude-code-20250219";
            Some(if let Some(beta) = headers.get("anthropic-beta") {
                if let Ok(beta_str) = beta.to_str() {
                    if beta_str.contains(CLAUDE_CODE_BETA) {
                        beta_str.to_string()
                    } else {
                        format!("{CLAUDE_CODE_BETA},{beta_str}")
                    }
                } else {
                    CLAUDE_CODE_BETA.to_string()
                }
            } else {
                CLAUDE_CODE_BETA.to_string()
            })
        } else if codex_impersonate_claude_code || codex_anthropic_one_m {
            // Codex→Anthropic: emulation injects the claude-code marker; a [1m]
            // model injects the context-1m marker.
            let mut betas: Vec<&str> = Vec::new();
            if codex_impersonate_claude_code {
                betas.push("claude-code-20250219");
            }
            if codex_anthropic_one_m {
                betas.push("context-1m-2025-08-07");
            }
            Some(betas.join(","))
        } else {
            None
        };

        // ============================================================
        // Build the ordered HeaderMap: inline replacement, keeping the client's original order
        // ============================================================
        let mut ordered_headers = http::HeaderMap::new();
        let mut saw_auth = false;
        let mut saw_accept_encoding = false;
        let mut saw_accept = false;
        let mut saw_user_agent = false;
        let mut saw_anthropic_beta = false;
        let mut saw_anthropic_version = false;

        for (key, value) in headers {
            let key_str = key.as_str();

            // --- host: replaced in place with the upstream host (keeping the client's original
            //  position) ---
            if key_str.eq_ignore_ascii_case("host") {
                if let Some(ref host_val) = upstream_host {
                    if let Ok(hv) = http::HeaderValue::from_str(host_val) {
                        ordered_headers.append(key.clone(), hv);
                    }
                }
                continue;
            }

            // --- connection / tracing / CDN headers: skipped unconditionally ---
            if matches!(
                key_str,
                "content-length"
                    | "transfer-encoding"
                    | "x-forwarded-host"
                    | "x-forwarded-port"
                    | "x-forwarded-proto"
                    | "forwarded"
                    | "cf-connecting-ip"
                    | "cf-ipcountry"
                    | "cf-ray"
                    | "cf-visitor"
                    | "true-client-ip"
                    | "fastly-client-ip"
                    | "x-azure-clientip"
                    | "x-azure-fdid"
                    | "x-azure-ref"
                    | "akamai-origin-hop"
                    | "x-akamai-config-log-detail"
                    | "x-request-id"
                    | "x-correlation-id"
                    | "x-trace-id"
                    | "x-amzn-trace-id"
                    | "x-b3-traceid"
                    | "x-b3-spanid"
                    | "x-b3-parentspanid"
                    | "x-b3-sampled"
                    | "traceparent"
                    | "tracestate"
            ) {
                continue;
            }

            // --- auth headers: replaced with the auth headers from the adapter (at the original
            //  position) ---
            if key_str.eq_ignore_ascii_case("authorization")
                || key_str.eq_ignore_ascii_case("x-api-key")
                || key_str.eq_ignore_ascii_case("x-goog-api-key")
            {
                // Codex official account cards deliberately keep credentials
                // out of provider storage. `requires_openai_auth = true` makes
                // Codex send the active ChatGPT authorization, which must reach
                // the official upstream unchanged. Other credential headers
                // are still discarded.
                if codex_official_auth_passthrough && key_str.eq_ignore_ascii_case("authorization")
                {
                    saw_auth = true;
                    ordered_headers.append(key.clone(), value.clone());
                    continue;
                }
                if !saw_auth {
                    saw_auth = true;
                    for (ah_name, ah_value) in &auth_headers {
                        ordered_headers.append(ah_name.clone(), ah_value.clone());
                    }
                }
                continue;
            }

            // --- x-app — during Codex→Anthropic emulation, `cli` is injected uniformly below ---
            if codex_impersonate_claude_code && key_str.eq_ignore_ascii_case("x-app") {
                continue;
            }

            // --- Codex/OpenAI fingerprint headers — never leak to an Anthropic upstream ---
            // These are client/session identifiers from the incoming Codex request, not Anthropic
            // protocol headers. Forwarding them both leaks identity and can defeat strict gateway
            // fingerprint checks.
            // The full set lives in `is_codex_client_fingerprint_header` so it stays in one
            // place. (HeaderName is lowercased by the http crate, so a direct match is safe.)
            // They are stripped too when a Codex Stack request is sent to a third party: when the
            // official side is routed, every Codex request carries the ChatGPT identity
            // (`chatgpt-account-id` etc.), which may only be sent to the official upstream. A
            // Stack target is never an official account, but we still judge by upstream here, in
            // case that is relaxed later. Codex only: Claude Code's own `x-stainless-*` are
            // normal Anthropic SDK request headers and Stack requests forward them as usual.
            if (codex_responses_to_anthropic
                || (codex_stack_request && !codex_official_auth_passthrough))
                && is_codex_client_fingerprint_header(key_str)
            {
                continue;
            }

            // --- accept — force application/json on the Codex→Anthropic path ---
            // The Codex CLI sends `Accept: text/event-stream`, whereas a native
            // Anthropic client sends `application/json` (streaming is driven by
            // the body's stream:true). Strict Anthropic gateways return 406 Not
            // Acceptable for an event-stream Accept, so normalize it here.
            if codex_responses_to_anthropic && key_str.eq_ignore_ascii_case("accept") {
                if !saw_accept {
                    saw_accept = true;
                    ordered_headers.append(
                        http::header::ACCEPT,
                        http::HeaderValue::from_static("application/json"),
                    );
                }
                continue;
            }

            // --- accept-encoding: force identity on transform / SSE paths, otherwise keep the
            //  original value ---
            if key_str.eq_ignore_ascii_case("accept-encoding") {
                if !saw_accept_encoding {
                    saw_accept_encoding = true;
                    if force_identity_encoding {
                        ordered_headers.append(
                            http::header::ACCEPT_ENCODING,
                            http::HeaderValue::from_static("identity"),
                        );
                    } else {
                        ordered_headers.append(key.clone(), value.clone());
                    }
                }
                continue;
            }

            // --- user-agent: provider-level override for local proxy routing ---
            if !is_copilot && key_str.eq_ignore_ascii_case("user-agent") {
                if !saw_user_agent {
                    saw_user_agent = true;
                    if let Some(ref ua) = custom_user_agent {
                        ordered_headers.append(http::header::USER_AGENT, ua.clone());
                    } else {
                        ordered_headers.append(key.clone(), value.clone());
                    }
                }
                continue;
            }

            // --- anthropic-beta: replaced with the rebuilt value (ensures it contains the
            //  claude-code marker) ---
            if key_str.eq_ignore_ascii_case("anthropic-beta") {
                if !saw_anthropic_beta {
                    saw_anthropic_beta = true;
                    if let Some(ref beta_val) = anthropic_beta_value {
                        if let Ok(hv) = http::HeaderValue::from_str(beta_val) {
                            ordered_headers.append("anthropic-beta", hv);
                        }
                    }
                }
                continue;
            }

            // --- anthropic-version: pass through the client's value ---
            if key_str.eq_ignore_ascii_case("anthropic-version") {
                if should_send_anthropic_headers {
                    saw_anthropic_version = true;
                    ordered_headers.append(key.clone(), value.clone());
                }
                continue;
            }

            // --- Copilot fingerprint headers: skipped (provided by auth_headers) ---
            if copilot_fingerprint_headers
                .iter()
                .any(|h| key_str.eq_ignore_ascii_case(h))
            {
                continue;
            }

            // --- default: pass through ---
            ordered_headers.append(key.clone(), value.clone());
        }

        // If the original request had no auth header, append it at the end
        if !saw_auth && !auth_headers.is_empty() {
            for (ah_name, ah_value) in &auth_headers {
                ordered_headers.append(ah_name.clone(), ah_value.clone());
            }
        }

        // Transform / SSE paths add identity when missing; plain pass-through doesn't add
        // accept-encoding on its own
        if !saw_accept_encoding && force_identity_encoding {
            ordered_headers.append(
                http::header::ACCEPT_ENCODING,
                http::HeaderValue::from_static("identity"),
            );
        }

        // On the Codex→Anthropic path, add application/json when Accept is missing (matching a native Anthropic client).
        if codex_responses_to_anthropic && !saw_accept {
            ordered_headers.append(
                http::header::ACCEPT,
                http::HeaderValue::from_static("application/json"),
            );
        }

        // Codex→Anthropic emulation: inject Claude Code's x-app: cli
        if codex_impersonate_claude_code {
            ordered_headers.append("x-app", http::HeaderValue::from_static("cli"));
        }

        if !saw_user_agent {
            if let Some(ua) = custom_user_agent
                .as_ref()
                .or(opencode_fallback_user_agent.as_ref())
            {
                ordered_headers.append(http::header::USER_AGENT, ua.clone());
            }
        }

        // If the original request had no anthropic-beta and there is a value to add, append it
        if !saw_anthropic_beta {
            if let Some(ref beta_val) = anthropic_beta_value {
                if let Ok(hv) = http::HeaderValue::from_str(beta_val) {
                    ordered_headers.append("anthropic-beta", hv);
                }
            }
        }

        // anthropic-version: add the default only when it is missing.
        // The Codex→Anthropic path also needs this header. Note this is independent
        // of anthropic-beta: the Claude Code-specific beta is only sent when
        // impersonation is on (handled above); on the plain Codex→Anthropic path
        // (impersonation off) anthropic-version is still required but no beta is sent.
        if (should_send_anthropic_headers || codex_responses_to_anthropic) && !saw_anthropic_version
        {
            ordered_headers.append(
                "anthropic-version",
                http::HeaderValue::from_static("2023-06-01"),
            );
        }

        // The Codex OAuth reverse proxy matches the official Codex CLI's session routing signals
        // as far as possible.
        // Only send the client-provided session_id; a generated UUID differs every time and would
        // actually break prefix caching.
        for (name, value) in codex_oauth_session_headers {
            ordered_headers.insert(name, value);
        }

        // Serialize the request body. GET/HEAD are idempotent/safe methods and by HTTP semantics
        // shouldn't carry a body; forcing a JSON body onto them makes some upstreams (such as
        // Google Gemini's models.list) reject the request.
        let body_bytes = if matches!(method, &http::Method::GET | &http::Method::HEAD) {
            Vec::new()
        } else {
            serde_json::to_vec(&filtered_body).map_err(|e| {
                ProxyError::Internal(format!("Failed to serialize request body: {e}"))
            })?
        };

        // Ensure content-type exists
        if !ordered_headers.contains_key(http::header::CONTENT_TYPE) {
            ordered_headers.insert(
                http::header::CONTENT_TYPE,
                http::HeaderValue::from_static("application/json"),
            );
        }

        apply_local_proxy_header_overrides(
            &mut ordered_headers,
            provider
                .meta
                .as_ref()
                .and_then(|meta| meta.local_proxy_request_overrides.as_ref()),
            is_copilot,
        );

        // The workspace of managed OAuth is determined by the account binding and overrides old
        // values configured by the client or local proxy.
        if let Some(ref account_id) = codex_oauth_account_id {
            if let Ok(value) = http::HeaderValue::from_str(account_id) {
                ordered_headers.insert("chatgpt-account-id", value);
            }
        }

        reject_proxy_placeholder_for_managed_account_upstream(&url, &ordered_headers)?;

        // Redaction of the target URL in logs covers two cases:
        // - With known secrets (log_secrets non-empty): log the redacted full URL, stripping
        //   userinfo/query and erasing known secret values, keeping host+path to help diagnose
        //   404s caused by a misconfigured base_url path.
        // - Without known secrets: the credential may be entirely embedded in the path with no
        //   way to redact it, so only the origin is logged, to keep the default Info level from
        //   writing a path like https://gw/<KEY>/v1 to disk in full.
        let target_for_log = if log_secrets.is_empty() {
            crate::redact_url_origin_for_log(&url)
        } else {
            crate::redact_url_for_log_with_secrets(&url, &log_secrets)
        };

        // Output the request info log
        let tag = adapter.name();
        let request_model = filtered_body
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("<none>");
        log::info!("[{tag}] >>> 请求目标: {target_for_log} (model={request_model})");
        log::debug!(
            "[{tag}] >>> 请求体已准备: bytes={}, hash={} (content omitted)",
            body_bytes.len(),
            short_value_hash(Some(&filtered_body))
        );

        // Determine the timeout
        let timeout = if self.non_streaming_timeout.is_zero() {
            std::time::Duration::from_secs(600) // Default 600 seconds
        } else {
            self.non_streaming_timeout
        };

        // Get the global proxy URL
        let upstream_proxy_url: Option<String> = super::http_client::get_current_proxy_url();

        // SOCKS5 proxies don't support CONNECT tunnels, so reqwest is needed
        let is_socks_proxy = upstream_proxy_url
            .as_deref()
            .map(|u| u.starts_with("socks5"))
            .unwrap_or(false);

        let preserve_exact_header_case = should_preserve_exact_header_case(
            adapter.name(),
            provider,
            resolved_claude_api_format.as_deref(),
            is_copilot,
        );

        // Send the request
        let response = if is_socks_proxy || !preserve_exact_header_case {
            // OpenAI / Copilot / Codex style backends don't depend on the original header case;
            // use the reqwest connection pool to avoid a new handshake on every request with the
            // raw TCP/TLS path. SOCKS5 can also only go through reqwest.
            log::debug!(
                "[Forwarder] Using pooled reqwest client (preserve_exact_header_case={preserve_exact_header_case}, socks_proxy={is_socks_proxy})"
            );
            let client = super::http_client::get();
            let mut request = client.request(method.clone(), &url);
            if request_is_streaming {
                // reqwest's timeout is a whole-request timeout; streaming requests are handed to
                // response_processor for first-packet / idle-period timeout control, so long
                // streams aren't wrongly killed by total duration.
                request = request.timeout(std::time::Duration::from_secs(24 * 60 * 60));
            } else if !self.non_streaming_timeout.is_zero() {
                request = request.timeout(self.non_streaming_timeout);
            }
            for (key, value) in &ordered_headers {
                request = request.header(key, value);
            }
            let send = request.body(body_bytes).send();
            let send_result = if request_is_streaming {
                let header_timeout = if self.streaming_first_byte_timeout.is_zero() {
                    timeout
                } else {
                    self.streaming_first_byte_timeout
                };
                tokio::time::timeout(header_timeout, send)
                    .await
                    .map_err(|_| {
                        ProxyError::Timeout(format!(
                            "流式响应首包超时: {}s（上游未返回响应头）",
                            header_timeout.as_secs()
                        ))
                    })?
            } else {
                send.await
            };
            let reqwest_resp = send_result.map_err(map_reqwest_send_error)?;
            ProxyResponse::Reqwest(reqwest_resp)
        } else {
            // HTTP proxy or direct connection: use hyper raw write (preserves header case).
            // If there is an HTTP proxy, hyper_client tunnels through it with CONNECT
            let uri: http::Uri = url.parse().map_err(|e| {
                ProxyError::ForwardFailed(format!("Invalid upstream URL ({target_for_log}): {e}"))
            })?;
            super::hyper_client::send_request(
                uri,
                &target_for_log,
                method.clone(),
                ordered_headers,
                extensions.clone(),
                body_bytes,
                timeout,
                upstream_proxy_url.as_deref(),
            )
            .await?
        };

        // Check the response status
        let status = response.status();

        if status.is_success() {
            let mut response = self
                .prepare_success_response_for_failover(response, request_is_streaming)
                .await?;
            // Streaming requests normally return SSE. If a compatible gateway
            // explicitly returns JSON instead, buffer and validate it inside the retry
            // loop as well so a 2xx Anthropic error envelope can still fail over. Do
            // not buffer unknown content types: some gateways omit the SSE header.
            if codex_responses_to_anthropic && (!request_is_streaming || response.is_json()) {
                response = self
                    .validate_codex_anthropic_success_response(response)
                    .await?;
            } else if matches!(
                resolved_claude_api_format.as_deref(),
                Some("openai_responses")
            ) {
                if !request_is_streaming || response.is_json() {
                    // Claude→Responses gateways can also return a semantic failure in an
                    // HTTP 2xx Response object. Validate buffered/JSON bodies inside the
                    // retry loop so an early failure can still select another provider.
                    response = self.validate_responses_success_response(response).await?;
                } else {
                    // Delay committing the downstream stream until the upstream emits
                    // either productive output or a valid non-failure terminal event.
                    // A response.failed/error before output remains failover-safe.
                    response = self.validate_responses_stream_start(response).await?;
                }
            } else if matches!(app_type, AppType::Codex | AppType::GrokBuild)
                && !codex_responses_to_chat
                && !codex_responses_to_anthropic
                && request_is_streaming
                && !response.is_json()
                && self.rectifier_config.enabled
                && carries_encrypted_agent_task(&filtered_body)
            {
                response = self
                    .hold_encrypted_agent_task_stream(response, &filtered_body)
                    .await?;
            }
            Ok((response, resolved_claude_api_format, outbound_model))
        } else {
            let status_code = status.as_u16();
            // Error responses may also be compressed by the upstream (content-encoding). reqwest
            // has no automatic decompression feature enabled, so what we get here is raw bytes;
            // without decompressing, a compressed error body would become non-UTF-8 at from_utf8
            // and be discarded, hiding details such as upstream rate limiting/auth.
            let encoding = get_content_encoding(response.headers());
            let raw = response.bytes_with_limit(MAX_RESPONSE_BODY_BYTES).await?;
            let decoded = match encoding {
                Some(encoding) => {
                    match decompress_body_with_limit(&encoding, &raw, MAX_RESPONSE_BODY_BYTES) {
                        Ok(Some(decompressed)) => decompressed,
                        // Unsupported encoding / decompression failure / over the limit after
                        // decompression: fall back to the (already size-limited) raw bytes,
                        // keeping as much readable information as possible
                        _ => raw.to_vec(),
                    }
                }
                None => raw.to_vec(),
            };
            let body_text = String::from_utf8(decoded).ok();

            Err(ProxyError::UpstreamError {
                status: status_code,
                body: body_text,
            })
        }
    }

    /// When failover is on, success can't be judged from the upstream response headers alone.
    ///
    /// - Non-streaming: first read the full body into memory; a read timeout/dropped connection
    ///   returns to the retry loop to try the next provider.
    /// - Streaming: wait at least for the first chunk, so an upstream that returns 200 and then
    ///   never emits SSE isn't wrongly recorded as success.
    async fn prepare_success_response_for_failover(
        &self,
        response: ProxyResponse,
        request_is_streaming: bool,
    ) -> Result<ProxyResponse, ProxyError> {
        if request_is_streaming {
            return self.prime_streaming_response(response).await;
        }

        if self.non_streaming_timeout.is_zero() {
            return Ok(response);
        }

        let status = response.status();
        let headers = response.headers().clone();
        let body_timeout = self.non_streaming_timeout;
        let body = tokio::time::timeout(
            body_timeout,
            response.bytes_with_limit(MAX_RESPONSE_BODY_BYTES),
        )
        .await
        .map_err(|_| {
            ProxyError::Timeout(format!(
                "响应体读取超时: {}s（上游发完响应头后 body 未到达）",
                body_timeout.as_secs()
            ))
        })??;

        Ok(ProxyResponse::buffered(status, headers, body))
    }

    /// Some Anthropic-compatible gateways return an Anthropic error envelope with
    /// HTTP 2xx. Validate it inside the retry loop so the request can fail over to
    /// the next provider; the response transformer runs too late for that.
    async fn validate_codex_anthropic_success_response(
        &self,
        response: ProxyResponse,
    ) -> Result<ProxyResponse, ProxyError> {
        let status = response.status();
        let headers = response.headers().clone();
        let encoding = get_content_encoding(&headers);
        let raw = response.bytes_with_limit(MAX_RESPONSE_BODY_BYTES).await?;
        let decoded = match encoding {
            Some(encoding) => {
                match decompress_body_with_limit(&encoding, &raw, MAX_RESPONSE_BODY_BYTES) {
                    Ok(Some(decompressed)) => decompressed,
                    _ => raw.to_vec(),
                }
            }
            None => raw.to_vec(),
        };

        if let Some(message) = codex_anthropic_error_envelope_message(&decoded) {
            return Err(ProxyError::TransformError(format!(
                "Anthropic upstream returned a 2xx error envelope: {message}"
            )));
        }

        Ok(ProxyResponse::buffered(status, headers, raw))
    }

    async fn validate_responses_success_response(
        &self,
        response: ProxyResponse,
    ) -> Result<ProxyResponse, ProxyError> {
        let status = response.status();
        let headers = response.headers().clone();
        let encoding = get_content_encoding(&headers);
        let raw = response.bytes_with_limit(MAX_RESPONSE_BODY_BYTES).await?;
        let decoded = match encoding {
            Some(encoding) => {
                match decompress_body_with_limit(&encoding, &raw, MAX_RESPONSE_BODY_BYTES) {
                    Ok(Some(decompressed)) => decompressed,
                    _ => raw.to_vec(),
                }
            }
            None => raw.to_vec(),
        };

        if let Some(message) = responses_error_envelope_message(&decoded) {
            return Err(ProxyError::TransformError(format!(
                "Responses upstream returned a 2xx failure: {message}"
            )));
        }

        Ok(ProxyResponse::buffered(status, headers, raw))
    }

    async fn validate_responses_stream_start(
        &self,
        response: ProxyResponse,
    ) -> Result<ProxyResponse, ProxyError> {
        const MAX_PRIME_BYTES: usize = 256 * 1024;

        let status = response.status();
        let headers = response.headers().clone();
        let mut stream = Box::pin(response.bytes_stream());
        let mut replay_chunks: Vec<Bytes> = Vec::new();
        let mut parse_buffer = String::new();
        let mut utf8_remainder = Vec::new();

        loop {
            let next = if self.streaming_first_byte_timeout.is_zero() {
                stream.next().await
            } else {
                tokio::time::timeout(self.streaming_first_byte_timeout, stream.next())
                    .await
                    .map_err(|_| {
                        ProxyError::Timeout(format!(
                            "Responses stream produced no semantic output within {}s",
                            self.streaming_first_byte_timeout.as_secs()
                        ))
                    })?
            };

            let Some(chunk) = next else {
                if let Some(outcome) = inspect_responses_json_document(&parse_buffer) {
                    outcome?;
                    let replay = futures::stream::iter(replay_chunks.into_iter().map(Ok));
                    return Ok(ProxyResponse::streamed(status, headers, replay));
                }
                if !parse_buffer.trim().is_empty() {
                    if let Some(outcome) = inspect_responses_start_event(parse_buffer.trim()) {
                        outcome?;
                        let replay = futures::stream::iter(replay_chunks.into_iter().map(Ok));
                        return Ok(ProxyResponse::streamed(status, headers, replay));
                    }
                }
                return Err(ProxyError::ForwardFailed(
                    "Responses stream ended before producing output or a terminal event"
                        .to_string(),
                ));
            };
            let chunk = chunk.map_err(|error| {
                ProxyError::ForwardFailed(format!(
                    "Failed while validating Responses stream start: {error}"
                ))
            })?;
            crate::proxy::sse::append_utf8_safe(&mut parse_buffer, &mut utf8_remainder, &chunk);
            replay_chunks.push(chunk);

            // Some compatible gateways ignore `stream:true` and return a complete
            // Responses JSON document without a JSON content-type. Recognize that
            // shape before looking for SSE delimiters; pretty-printed JSON may itself
            // contain blank lines and must stay intact.
            if let Some(outcome) = inspect_responses_json_document(&parse_buffer) {
                outcome?;
                let replay = futures::stream::iter(replay_chunks.into_iter().map(Ok)).chain(stream);
                return Ok(ProxyResponse::streamed(status, headers, replay));
            }

            while let Some(block) = crate::proxy::sse::take_sse_block(&mut parse_buffer) {
                if let Some(outcome) = inspect_responses_start_event(&block) {
                    outcome?;
                    let replay =
                        futures::stream::iter(replay_chunks.into_iter().map(Ok)).chain(stream);
                    return Ok(ProxyResponse::streamed(status, headers, replay));
                }
            }

            if replay_chunks.iter().map(Bytes::len).sum::<usize>() >= MAX_PRIME_BYTES {
                log::warn!(
                    "[Claude/Responses] semantic stream priming exceeded {MAX_PRIME_BYTES} bytes; committing buffered stream"
                );
                let replay = futures::stream::iter(replay_chunks.into_iter().map(Ok)).chain(stream);
                return Ok(ProxyResponse::streamed(status, headers, replay));
            }
        }
    }

    /// When the last item of a pass-through Responses request is a subagent task with ciphertext
    /// (see `opaque_state_rectifier::carries_encrypted_agent_task`), see the first non-lifecycle
    /// event before handing over the stream: an upstream that can't decrypt the ciphertext replies
    /// `response.failed` in the stream, before any output; in that case it is turned into an
    /// upstream error, returning to the retry loop to be rectified or explained just like an HTTP
    /// error. In all other cases (there is output, another failure, deadline reached, too much
    /// buffered) the bytes already read are reattached as is, and the stream the client sees is
    /// the same as if it had not passed through here.
    ///
    /// The whole buffering stage has a single deadline (not restarted for each chunk read): even
    /// when the upstream keeps sending heartbeats before output, the stream must still be handed
    /// over on time. Failing to decrypt ciphertext is an error the upstream reports as soon as it
    /// receives the request, without waiting for generation, so hold it at most [`MAX_HOLD`], or
    /// the first-packet timeout when that is shorter.
    async fn hold_encrypted_agent_task_stream(
        &self,
        response: ProxyResponse,
        request: &Value,
    ) -> Result<ProxyResponse, ProxyError> {
        const MAX_HOLD_BYTES: usize = 256 * 1024;
        const MAX_HOLD: std::time::Duration = std::time::Duration::from_secs(10);

        let window = match self.streaming_first_byte_timeout {
            timeout if timeout.is_zero() => MAX_HOLD,
            timeout => timeout.min(MAX_HOLD),
        };
        let deadline = tokio::time::Instant::now() + window;
        let status = response.status();
        let headers = response.headers().clone();
        let mut stream = Box::pin(response.bytes_stream());
        let mut replay_chunks: Vec<Bytes> = Vec::new();
        let mut held_bytes = 0usize;
        let mut parse_buffer = String::new();
        let mut utf8_remainder = Vec::new();

        'hold: loop {
            let Ok(next) = tokio::time::timeout_at(deadline, stream.next()).await else {
                break 'hold;
            };
            let Some(chunk) = next else {
                break 'hold;
            };
            // The stream hasn't been handed over yet, so a read error returns to the retry loop
            // just like an error before the first packet.
            let chunk = chunk
                .map_err(|error| ProxyError::ForwardFailed(format!("读取流式响应失败: {error}")))?;
            crate::proxy::sse::append_utf8_safe(&mut parse_buffer, &mut utf8_remainder, &chunk);
            held_bytes += chunk.len();
            replay_chunks.push(chunk);

            while let Some(block) = crate::proxy::sse::take_sse_block(&mut parse_buffer) {
                match encrypted_task_stream_start(&block, request) {
                    StreamStart::Pending => {}
                    StreamStart::Commit => break 'hold,
                    StreamStart::Rejected(error) => return Err(error),
                }
            }
            if held_bytes > MAX_HOLD_BYTES {
                break 'hold;
            }
        }

        let replay = futures::stream::iter(replay_chunks.into_iter().map(Ok)).chain(stream);
        Ok(ProxyResponse::streamed(status, headers, replay))
    }

    async fn prime_streaming_response(
        &self,
        response: ProxyResponse,
    ) -> Result<ProxyResponse, ProxyError> {
        if self.streaming_first_byte_timeout.is_zero() {
            return Ok(response);
        }

        let status = response.status();
        let headers = response.headers().clone();
        let timeout = self.streaming_first_byte_timeout;
        let mut stream = Box::pin(response.bytes_stream());

        let first = tokio::time::timeout(timeout, stream.next())
            .await
            .map_err(|_| {
                ProxyError::Timeout(format!(
                    "流式响应首包超时: {}s（上游已返回响应头但未返回数据）",
                    timeout.as_secs()
                ))
            })?;

        let Some(first) = first else {
            return Err(ProxyError::ForwardFailed(
                "流式响应在首包到达前结束".to_string(),
            ));
        };

        let first =
            first.map_err(|e| ProxyError::ForwardFailed(format!("读取流式响应首包失败: {e}")))?;

        let replay = futures::stream::once(async move { Ok(first) }).chain(stream);
        Ok(ProxyResponse::streamed(status, headers, replay))
    }

    fn codex_copilot_request_context(
        &self,
        is_codex_copilot_responses: bool,
        body: &Value,
    ) -> Option<CopilotRequestContext> {
        if !is_codex_copilot_responses || !self.copilot_optimizer_config.enabled {
            return None;
        }
        Some(CopilotRequestContext {
            classification: super::copilot_optimizer::classify_responses_request(body),
            // Keep Codex request IDs per-request; only the interaction ID groups a session.
            request_id: None,
            interaction_id: self
                .session_client_provided
                .then(|| super::copilot_optimizer::deterministic_interaction_id(&self.session_id))
                .flatten(),
        })
    }

    async fn resolve_claude_api_format(
        &self,
        provider: &Provider,
        body: &Value,
        is_copilot: bool,
    ) -> String {
        if !is_copilot {
            return super::providers::get_claude_api_format(provider).to_string();
        }

        self.resolve_copilot_api_format(provider, body)
            .await
            .to_string()
    }

    async fn resolve_copilot_api_format(&self, provider: &Provider, body: &Value) -> &'static str {
        let model = body.get("model").and_then(|value| value.as_str());
        let vendor = match model {
            Some(model_id) => self.copilot_model_vendor(provider, model_id).await,
            None => None,
        };
        copilot_api_format_for_vendor(vendor.as_deref())
    }

    /// Use the Copilot live `/models` list to confirm the model ID is really available, degrading
    /// by family when not found.
    /// Synchronous on a cache hit; the first request, or after the 5 min cache expires, triggers
    /// one HTTP call.
    async fn apply_copilot_live_model_resolution(
        &self,
        provider: &Provider,
        body: &mut serde_json::Value,
    ) {
        let Some(model_id) = body.get("model").and_then(|v| v.as_str()) else {
            return;
        };
        let model_id = model_id.to_string();

        let Some(app_handle) = &self.app_handle else {
            return;
        };
        let copilot_state = app_handle.state::<CopilotAuthState>();
        let copilot_auth = copilot_state.0.read().await;
        let account_id = provider
            .meta
            .as_ref()
            .and_then(|m| m.managed_account_id_for("github_copilot"));

        let models_result = match account_id.as_deref() {
            Some(id) => copilot_auth.fetch_models_for_account(id).await,
            None => copilot_auth.fetch_models().await,
        };

        let models = match models_result {
            Ok(m) => m,
            Err(err) => {
                log::debug!("[Copilot] live model list unavailable, skip resolution: {err}");
                return;
            }
        };

        if let Some(resolved) =
            super::providers::copilot_model_map::resolve_against_models(&model_id, &models)
        {
            log::info!("[Copilot] live-model resolve: {model_id} → {resolved}");
            body["model"] = serde_json::Value::String(resolved);
        }
    }

    async fn resolve_codex_copilot_model(
        &self,
        provider: &Provider,
        body: &Value,
        api_format: CodexCopilotApiFormat,
    ) -> Result<Option<ResolvedCopilotModel>, ProxyError> {
        let model_id = body
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .ok_or_else(|| {
                ProxyError::InvalidRequest(
                    "Codex Copilot requests require a non-empty string model".to_string(),
                )
            })?;
        let app_handle = self.app_handle.as_ref().ok_or_else(|| {
            ProxyError::ConfigError(format!(
                "GitHub Copilot capabilities for model {model_id} cannot be resolved: AppHandle unavailable"
            ))
        })?;

        let copilot_state = app_handle.state::<CopilotAuthState>();
        let copilot_auth = copilot_state.0.read().await;
        let account_id = provider
            .meta
            .as_ref()
            .and_then(|meta| meta.managed_account_id_for("github_copilot"));
        let resolved = match account_id.as_deref() {
            Some(id) => {
                copilot_auth
                    .resolve_model_for_account(id, model_id, api_format)
                    .await
            }
            None => copilot_auth.resolve_model(model_id, api_format).await,
        };

        resolved.map_err(|error| codex_copilot_lookup_error(model_id, error))
    }

    async fn copilot_model_vendor(&self, provider: &Provider, model_id: &str) -> Option<String> {
        let Some(app_handle) = &self.app_handle else {
            log::debug!("[Copilot] AppHandle unavailable, fallback to chat/completions");
            return None;
        };

        let copilot_state = app_handle.state::<CopilotAuthState>();
        let copilot_auth = copilot_state.0.read().await;
        let account_id = provider
            .meta
            .as_ref()
            .and_then(|m| m.managed_account_id_for("github_copilot"));

        let vendor_result = match account_id.as_deref() {
            Some(id) => {
                copilot_auth
                    .get_model_vendor_for_account(id, model_id)
                    .await
            }
            None => copilot_auth.get_model_vendor(model_id).await,
        };

        match vendor_result {
            Ok(Some(vendor)) => Some(vendor),
            Ok(None) => {
                log::debug!(
                    "[Copilot] Model vendor unavailable for {model_id}, fallback to chat/completions"
                );
                None
            }
            Err(err) => {
                log::warn!(
                    "[Copilot] Failed to resolve model vendor for {model_id}, fallback to chat/completions: {err}"
                );
                None
            }
        }
    }

    fn categorize_proxy_error(&self, error: &ProxyError, provider: &Provider) -> ErrorCategory {
        // Authentication belongs to the Codex client for an official route.
        // Every retry would reuse the selected account's inbound Authorization
        // header against another card, so no official-route error may fail over.
        if super::providers::is_codex_official_provider(provider) {
            return ErrorCategory::NonRetryable;
        }

        // xAI OAuth mirrors the same rule for token acquisition: a local
        // AuthError means the managed account needs re-login. Failing over
        // would silently move the conversation off the selected Grok account
        // and poison the provider's health state for an account-level issue.
        if provider.is_xai_oauth() && matches!(error, ProxyError::AuthError(_)) {
            return ErrorCategory::NonRetryable;
        }

        match error {
            // Network and upstream errors: both should try the next provider
            ProxyError::Timeout(_) => ErrorCategory::Retryable,
            ProxyError::ForwardFailed(_) => ErrorCategory::Retryable,
            ProxyError::ProviderUnhealthy(_) => ErrorCategory::Retryable,
            // Upstream HTTP errors: bucketed by status code.
            //
            // Status codes where the client request itself is at fault would be rejected by any
            // provider, and continuing to poll only amplifies the error rate, pollutes circuit
            // breaker health and wastes quota:
            //   400 Bad Request / 422 Unprocessable Entity   ← request body format or semantic
            //   error
            //   405 Method Not Allowed / 406 Not Acceptable  ← method or Accept error
            //   413 Payload Too Large / 414 URI Too Long     ← client built something over the
            //   limit
            //   415 Unsupported Media Type                    ← Content-Type error
            //   501 Not Implemented                           ← upstream protocol really doesn't
            //   support it
            //
            // Other 4xx (401/403/404/408/409/429/451 etc.) and all 5xx stay Retryable: another
            // provider may hold a different key, quota, region or model mapping.
            ProxyError::UpstreamError { status, .. } => match *status {
                400 | 405 | 406 | 413 | 414 | 415 | 422 | 501 => ErrorCategory::NonRetryable,
                _ => ErrorCategory::Retryable,
            },
            // Provider-level config/conversion problem: switching to another provider may succeed
            ProxyError::ConfigError(_) => ErrorCategory::Retryable,
            ProxyError::TransformError(_) => ErrorCategory::Retryable,
            ProxyError::AuthError(_) => ErrorCategory::Retryable,
            ProxyError::StreamIdleTimeout(_) => ErrorCategory::Retryable,
            // No available provider: all providers have been tried, can't retry
            ProxyError::NoAvailableProvider => ErrorCategory::NonRetryable,
            // Other errors (database/internal errors etc.): not a problem that switching
            // providers can solve
            _ => ErrorCategory::NonRetryable,
        }
    }
}

/// Extract the error message from ProxyError
fn extract_error_message(error: &ProxyError) -> Option<String> {
    match error {
        ProxyError::UpstreamError { body, .. } => body.clone(),
        _ => Some(error.to_string()),
    }
}

/// Detect whether the provider is Bedrock (judged by the CLAUDE_CODE_USE_BEDROCK environment
/// variable)
fn is_bedrock_provider(provider: &Provider) -> bool {
    provider
        .settings_config
        .get("env")
        .and_then(|e| e.get("CLAUDE_CODE_USE_BEDROCK"))
        .and_then(|v| v.as_str())
        .map(|v| v == "1")
        .unwrap_or(false)
}

fn refresh_success_rate(status: &mut ProxyStatus) {
    if status.total_requests > 0 {
        status.success_rate =
            (status.success_requests as f32 / status.total_requests as f32) * 100.0;
    }
}

fn build_retryable_failure_log(
    provider_name: &str,
    attempted_providers: usize,
    total_providers: usize,
    error: &ProxyError,
) -> (&'static str, String) {
    let error_summary = summarize_proxy_error(error);

    if total_providers <= 1 {
        (
            log_fwd::SINGLE_PROVIDER_FAILED,
            format!("Provider {provider_name} 请求失败: {error_summary}"),
        )
    } else {
        (
            log_fwd::PROVIDER_FAILED_RETRY,
            format!(
                "Provider {provider_name} 失败，继续尝试下一个 ({attempted_providers}/{total_providers}): {error_summary}"
            ),
        )
    }
}

fn build_terminal_failure_log(
    attempted_providers: usize,
    total_providers: usize,
    last_error: Option<&ProxyError>,
) -> Option<(&'static str, String)> {
    if total_providers <= 1 {
        return None;
    }

    let error_summary = last_error
        .map(summarize_proxy_error)
        .unwrap_or_else(|| "未知错误".to_string());

    Some((
        log_fwd::ALL_PROVIDERS_FAILED,
        format!(
            "已尝试 {attempted_providers}/{total_providers} 个 Provider，均失败。最后错误: {error_summary}"
        ),
    ))
}

fn summarize_proxy_error(error: &ProxyError) -> String {
    match error {
        ProxyError::UpstreamError { status, body } => {
            let body_summary = body
                .as_deref()
                .map(summarize_upstream_body)
                .filter(|summary| !summary.is_empty());

            match body_summary {
                Some(summary) => format!("上游 HTTP {status}: {summary}"),
                None => format!("上游 HTTP {status}"),
            }
        }
        ProxyError::Timeout(message) => {
            format!("请求超时: {}", summarize_text_for_log(message, 180))
        }
        ProxyError::ForwardFailed(message) => {
            format!("请求转发失败: {}", summarize_text_for_log(message, 180))
        }
        ProxyError::TransformError(message) => {
            format!("响应转换失败: {}", summarize_text_for_log(message, 180))
        }
        ProxyError::ConfigError(message) => {
            format!("配置错误: {}", summarize_text_for_log(message, 180))
        }
        ProxyError::AuthError(message) => {
            format!("认证失败: {}", summarize_text_for_log(message, 180))
        }
        _ => summarize_text_for_log(&error.to_string(), 180),
    }
}

fn summarize_upstream_body(body: &str) -> String {
    if let Ok(json_body) = serde_json::from_str::<Value>(body) {
        if let Some(message) = extract_json_error_message(&json_body) {
            return summarize_text_for_log(&message, 180);
        }

        if let Ok(compact_json) = serde_json::to_string(&json_body) {
            return summarize_text_for_log(&compact_json, 180);
        }
    }

    summarize_text_for_log(body, 180)
}

fn extract_json_error_message(body: &Value) -> Option<String> {
    let candidates = [
        body.pointer("/error/message"),
        body.pointer("/message"),
        body.pointer("/detail"),
        body.pointer("/error"),
    ];

    candidates
        .into_iter()
        .flatten()
        .find_map(|value| value.as_str().map(ToString::to_string))
}

fn split_endpoint_and_query(endpoint: &str) -> (&str, Option<&str>) {
    endpoint
        .split_once('?')
        .map_or((endpoint, None), |(path, query)| (path, Some(query)))
}

fn strip_beta_query(query: Option<&str>) -> Option<String> {
    let filtered = query.map(|query| {
        query
            .split('&')
            .filter(|pair| !pair.is_empty() && !pair.starts_with("beta="))
            .collect::<Vec<_>>()
            .join("&")
    });

    match filtered.as_deref() {
        Some("") | None => None,
        Some(_) => filtered,
    }
}

fn is_claude_messages_path(path: &str) -> bool {
    matches!(path, "/v1/messages" | "/claude/v1/messages")
}

fn rewrite_codex_responses_endpoint_to_chat(endpoint: &str) -> (String, Option<String>) {
    let (_path, query) = split_endpoint_and_query(endpoint);
    let passthrough_query = query.map(ToString::to_string);
    let target_path = "/chat/completions";
    let rewritten = match passthrough_query.as_deref() {
        Some(query) if !query.is_empty() => format!("{target_path}?{query}"),
        _ => target_path.to_string(),
    };

    (rewritten, passthrough_query)
}

/// Claude Code client fingerprint (used for Codex→Anthropic emulation to pass a
/// gateway's "Claude Code only" check).
const CLAUDE_CODE_USER_AGENT: &str = "claude-cli/1.0.119 (external, cli)";
const CLAUDE_CODE_SYSTEM_IDENTITY: &str =
    "You are Claude Code, Anthropic's official CLI for Claude.";

/// Insert the Claude Code identity as the first line before the `system` field in
/// the Anthropic request body.
///
/// Anthropic subscription/OAuth plans require the first system block to be exactly
/// this identity line. After conversion `system` is a string (from Codex
/// instructions); normalize it into an array here: [identity line, original system...].
fn prepend_claude_code_system_prompt(body: &mut Value) {
    let identity = serde_json::json!({ "type": "text", "text": CLAUDE_CODE_SYSTEM_IDENTITY });
    let mut blocks: Vec<Value> = vec![identity];
    match body.get("system") {
        Some(Value::String(existing)) if !existing.is_empty() => {
            blocks.push(serde_json::json!({ "type": "text", "text": existing }));
        }
        Some(Value::Array(existing)) => {
            // Idempotent: skip re-injection if the first block is already the identity line.
            if existing
                .first()
                .and_then(|b| b.get("text"))
                .and_then(|t| t.as_str())
                == Some(CLAUDE_CODE_SYSTEM_IDENTITY)
            {
                return;
            }
            blocks.extend(existing.iter().cloned());
        }
        _ => {}
    }
    body["system"] = Value::Array(blocks);
}

/// Headers a native Claude Code client never sends but the Codex/OpenAI CLI (and its
/// stainless SDK layer) do. Dropped for every Codex→Anthropic request so the upstream sees a
/// clean Anthropic client fingerprint. Centralized here so the set stays in one place and future
/// additions can't miss a code path. `key_str` is already lowercased by the http crate.
/// Whether `base_url` already ends in `endpoint_suffix` (e.g. `/v1/messages` or
/// `/chat/completions`), ignoring surrounding whitespace, any `?query`/`#fragment`, and a
/// trailing slash. Used to avoid double-appending the endpoint when a user pastes a full
/// URL but leaves the "full URL" switch off (`.../v1/messages` → `.../v1/messages/v1/messages`,
/// a non-retryable 400). `endpoint_suffix` must be lowercase.
fn base_url_is_full_endpoint(base_url: &str, endpoint_suffix: &str) -> bool {
    let trimmed = base_url.trim();
    // Match against the path only: a `?query`/`#fragment` on a full endpoint URL must not
    // hide the suffix (`.../v1/messages?beta=true` still ends in the endpoint).
    let path = match trimmed.split_once(['?', '#']) {
        Some((head, _)) => head,
        None => trimmed,
    };
    path.trim_end_matches('/')
        .to_ascii_lowercase()
        .ends_with(endpoint_suffix)
}

fn is_codex_client_fingerprint_header(key_str: &str) -> bool {
    matches!(
        key_str,
        "originator"
            | "session_id"
            | "session-id"
            | "thread-id"
            | "conversation_id"
            | "chatgpt-account-id"
            | "x-client-request-id"
            | "openai-beta"
            | "openai-organization"
            | "openai-project"
            // Codex's fixed request headers for the built-in openai (the value is the Codex
            // version number).
            | "version"
    ) || key_str.starts_with("x-stainless-")
        || key_str.starts_with("x-codex-")
        // In the ChatGPT logged-in state Codex sends these on every request: `x-oai-attestation`
        // (device attestation), `x-openai-fedramp`, `x-openai-account-routing-override`,
        // `x-openai-memgen-request`, `x-openai-internal-codex-responses-lite`,
        // `x-responsesapi-include-timing-metrics`.
        || key_str.starts_with("x-oai-")
        || key_str.starts_with("x-openai-")
        || key_str.starts_with("x-responsesapi-")
}

fn codex_anthropic_error_envelope_message(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    if value.get("type").and_then(Value::as_str) != Some("error") && value.get("error").is_none() {
        return None;
    }
    let error = value.get("error").unwrap_or(&value);
    let error_type = error.get("type").and_then(Value::as_str).unwrap_or("error");
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| error.to_string());
    Some(format!("{error_type}: {message}"))
}

fn responses_error_envelope_message(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let status = value.get("status").and_then(Value::as_str);
    let has_error = value.get("error").is_some_and(|error| !error.is_null());
    if !matches!(status, Some("failed" | "cancelled")) && !has_error {
        return None;
    }

    let error = value.get("error").unwrap_or(&value);
    let error_type = error
        .get("type")
        .and_then(Value::as_str)
        .or_else(|| error.get("code").and_then(Value::as_str))
        .unwrap_or_else(|| status.unwrap_or("error"));
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .filter(|message| !message.trim().is_empty())
        .unwrap_or(match status {
            Some("cancelled") => "response generation was cancelled",
            _ => "response generation failed",
        });
    Some(format!("{error_type}: {message}"))
}

/// Prompt caching is part of the Codex→Anthropic protocol bridge rather than an
/// optional Bedrock optimizer. Codex requests do not contain Anthropic
/// `cache_control`, so keep bridge caching on by default while still honoring the
/// dedicated cache-injection switch. Injected breakpoints always use Anthropic's
/// standard 5-minute TTL.
fn codex_anthropic_cache_config(config: &OptimizerConfig) -> OptimizerConfig {
    OptimizerConfig {
        enabled: true,
        thinking_optimizer: false,
        cache_injection: config.cache_injection,
    }
}

/// What to do after [`Forwarder::hold_encrypted_agent_task_stream`] sees a complete SSE block.
enum StreamStart {
    /// Lifecycle event (or not JSON), keep reading.
    Pending,
    /// There is output or a different outcome: hand over the stream.
    Commit,
    /// Before any output, the upstream states itself that it can't verify the ciphertext in the
    /// request.
    Rejected(ProxyError),
}

fn encrypted_task_stream_start(block: &str, request: &Value) -> StreamStart {
    let mut named_event = None;
    let mut data_lines = Vec::new();
    for line in block.lines() {
        if let Some(event) = crate::proxy::sse::strip_sse_field(line, "event") {
            named_event = Some(event.trim().to_string());
        } else if let Some(data) = crate::proxy::sse::strip_sse_field(line, "data") {
            data_lines.push(data);
        }
    }
    let Ok(value) = serde_json::from_str::<Value>(&data_lines.join("\n")) else {
        return StreamStart::Pending;
    };
    let event = named_event
        .as_deref()
        .filter(|event| !event.is_empty())
        .or_else(|| value.get("type").and_then(Value::as_str))
        .unwrap_or("");
    match event {
        "response.created" | "response.in_progress" | "response.queued" => StreamStart::Pending,
        "response.failed" | "error" => {
            let response = value.get("response").unwrap_or(&value);
            let error = response.get("error").unwrap_or(response);
            match super::opaque_state_rectifier::in_stream_rejection(error, request) {
                Some(rejection) => StreamStart::Rejected(rejection),
                None => StreamStart::Commit,
            }
        }
        _ => StreamStart::Commit,
    }
}

/// A streaming request may receive a whole JSON document even when the gateway
/// omits `application/json`. `None` means either "not JSON" or "not complete yet";
/// a parsed document is safe to commit unless it is a semantic failure envelope.
fn inspect_responses_json_document(buffer: &str) -> Option<Result<(), ProxyError>> {
    let trimmed = buffer.trim();
    if !matches!(trimmed.as_bytes().first(), Some(b'{') | Some(b'[')) {
        return None;
    }
    let _: Value = serde_json::from_str(trimmed).ok()?;
    if let Some(message) = responses_error_envelope_message(trimmed.as_bytes()) {
        return Some(Err(ProxyError::TransformError(format!(
            "Responses upstream returned a 2xx failure: {message}"
        ))));
    }
    Some(Ok(()))
}

/// Inspect one complete Responses SSE block while the response is still inside
/// the retry loop. `None` means the event is lifecycle-only and priming should
/// continue; `Some(Ok(()))` means it is safe to commit/replay the stream.
fn inspect_responses_start_event(block: &str) -> Option<Result<(), ProxyError>> {
    let mut named_event = None;
    let mut data_lines = Vec::new();
    for line in block.lines() {
        if let Some(event) = crate::proxy::sse::strip_sse_field(line, "event") {
            named_event = Some(event.trim().to_string());
        } else if let Some(data) = crate::proxy::sse::strip_sse_field(line, "data") {
            data_lines.push(data);
        }
    }
    if data_lines.is_empty() {
        return None;
    }
    let value: Value = match serde_json::from_str(&data_lines.join("\n")) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let event = named_event
        .as_deref()
        .filter(|event| !event.is_empty())
        .or_else(|| value.get("type").and_then(Value::as_str))
        .unwrap_or("");

    let response = value.get("response").unwrap_or(&value);
    if matches!(
        response.get("status").and_then(Value::as_str),
        Some("failed" | "cancelled")
    ) || response.get("error").is_some_and(|error| !error.is_null())
    {
        let error = response.get("error").unwrap_or(response);
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| error.as_str())
            .unwrap_or("Responses upstream failed before output");
        let error_type = error
            .get("type")
            .and_then(Value::as_str)
            .or_else(|| error.get("code").and_then(Value::as_str))
            .or_else(|| response.get("status").and_then(Value::as_str))
            .unwrap_or("upstream_error");
        return Some(Err(ProxyError::TransformError(format!(
            "Responses upstream {error_type}: {message}"
        ))));
    }

    match event {
        "response.failed" | "error" => {
            let error = response.get("error").unwrap_or(response);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
                .unwrap_or("Responses upstream emitted an error before output");
            let error_type = error
                .get("type")
                .and_then(Value::as_str)
                .or_else(|| error.get("code").and_then(Value::as_str))
                .unwrap_or("upstream_error");
            Some(Err(ProxyError::TransformError(format!(
                "Responses upstream {error_type}: {message}"
            ))))
        }
        "response.created" | "response.in_progress" | "response.queued" => None,
        "" => None,
        // Productive output, incomplete, and completed terminals are all safe to
        // expose. Mid-stream failures after this point are surfaced by the converter
        // but intentionally do not switch providers.
        _ => Some(Ok(())),
    }
}

/// Rewrite Codex's `/responses` (and variants) to Anthropic's `/v1/messages`, preserving the query.
fn rewrite_codex_responses_endpoint_to_anthropic(endpoint: &str) -> (String, Option<String>) {
    let (_path, query) = split_endpoint_and_query(endpoint);
    let passthrough_query = query.map(ToString::to_string);
    let target_path = "/v1/messages";
    let rewritten = match passthrough_query.as_deref() {
        Some(query) if !query.is_empty() => format!("{target_path}?{query}"),
        _ => target_path.to_string(),
    };

    (rewritten, passthrough_query)
}

fn is_managed_copilot_request(app_type: &AppType, provider: &Provider, base_url: &str) -> bool {
    provider
        .meta
        .as_ref()
        .and_then(|meta| meta.provider_type.as_deref())
        == Some("github_copilot")
        || (!matches!(app_type, AppType::Codex) && base_url.contains("githubcopilot.com"))
}

fn codex_copilot_lookup_error(model_id: &str, error: CopilotAuthError) -> ProxyError {
    let message =
        format!("Failed to resolve GitHub Copilot capabilities for model {model_id}: {error}");
    match error {
        CopilotAuthError::DeviceFlowNotStarted
        | CopilotAuthError::AuthorizationPending
        | CopilotAuthError::AccessDenied
        | CopilotAuthError::ExpiredToken
        | CopilotAuthError::GitHubTokenInvalid
        | CopilotAuthError::NoCopilotSubscription
        | CopilotAuthError::AccountNotFound(_) => ProxyError::AuthError(message),
        CopilotAuthError::NetworkError(_) | CopilotAuthError::CopilotTokenFetchFailed(_) => {
            ProxyError::ForwardFailed(message)
        }
        CopilotAuthError::ParseError(_)
        | CopilotAuthError::IoError(_)
        | CopilotAuthError::InvalidDomain(_) => ProxyError::ConfigError(message),
    }
}

fn apply_codex_copilot_model(
    body: &mut Value,
    resolved: Option<ResolvedCopilotModel>,
    api_format: CodexCopilotApiFormat,
) -> Result<CopilotTransport, ProxyError> {
    let requested = match api_format {
        CodexCopilotApiFormat::Auto => "a Responses or Chat Completions endpoint",
        CodexCopilotApiFormat::OpenaiResponses => {
            "the requested Responses endpoint (codexCopilotApiFormat=openai_responses)"
        }
        CodexCopilotApiFormat::OpenaiChat => {
            "the requested Chat Completions endpoint (codexCopilotApiFormat=openai_chat)"
        }
    };
    let Some(resolved) = resolved else {
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("<missing>");
        return Err(ProxyError::ConfigError(format!(
            "GitHub Copilot model {model} is unavailable for {requested} in this provider's catalogue"
        )));
    };
    let Some(transport) = resolved.transport else {
        return Err(ProxyError::ConfigError(format!(
            "GitHub Copilot model {} does not advertise {requested}",
            resolved.id
        )));
    };
    body["model"] = Value::String(resolved.id);
    Ok(transport)
}

fn rewrite_codex_endpoint_for_copilot(
    inbound_endpoint: &str,
    supported_endpoint: &str,
) -> (String, Option<String>) {
    let (inbound_path, query) = split_endpoint_and_query(inbound_endpoint);
    let passthrough_query = query.map(ToString::to_string);
    let mut target_path = supported_endpoint.trim_end_matches('/').to_string();
    if inbound_path.ends_with("/responses/compact")
        && matches!(target_path.as_str(), "/responses" | "/v1/responses")
    {
        target_path.push_str("/compact");
    }
    let rewritten = match passthrough_query.as_deref() {
        Some(query) if !query.is_empty() => format!("{target_path}?{query}"),
        _ => target_path,
    };
    (rewritten, passthrough_query)
}

fn copilot_api_format_for_vendor(vendor: Option<&str>) -> &'static str {
    if vendor.is_some_and(|vendor| vendor.eq_ignore_ascii_case("openai")) {
        "openai_responses"
    } else {
        "openai_chat"
    }
}

fn build_copilot_unversioned_url(base_url: &str, endpoint: &str) -> String {
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        endpoint.trim_start_matches('/')
    )
}

fn rewrite_claude_transform_endpoint(
    endpoint: &str,
    api_format: &str,
    is_copilot: bool,
    body: &Value,
) -> (String, Option<String>) {
    let (path, query) = split_endpoint_and_query(endpoint);
    let passthrough_query = if is_claude_messages_path(path) {
        strip_beta_query(query)
    } else {
        query.map(ToString::to_string)
    };

    if !is_claude_messages_path(path) {
        return (endpoint.to_string(), passthrough_query);
    }

    if api_format == "gemini_native" {
        let model =
            super::providers::transform_gemini::extract_gemini_model(body).unwrap_or("unknown");
        // Accept both bare ids (`gemini-2.5-pro`) and the resource-name
        // form (`models/gemini-2.5-pro`) that Gemini SDKs emit. See
        // `normalize_gemini_model_id` for rationale.
        let model = super::gemini_url::normalize_gemini_model_id(model);
        let is_stream = body
            .get("stream")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let target_path = if is_stream {
            format!("/v1beta/models/{model}:streamGenerateContent")
        } else {
            format!("/v1beta/models/{model}:generateContent")
        };

        let rewritten_query = merge_query_params(
            passthrough_query.as_deref(),
            if is_stream { Some("alt=sse") } else { None },
        );

        let rewritten = match rewritten_query.as_deref() {
            Some(query) if !query.is_empty() => format!("{target_path}?{query}"),
            _ => target_path,
        };

        return (rewritten, rewritten_query);
    }

    let target_path = if is_copilot && api_format == "openai_responses" {
        "/v1/responses"
    } else if is_copilot {
        "/chat/completions"
    } else if api_format == "openai_responses" {
        "/v1/responses"
    } else {
        "/v1/chat/completions"
    };

    let rewritten = match passthrough_query.as_deref() {
        Some(query) if !query.is_empty() => format!("{target_path}?{query}"),
        _ => target_path.to_string(),
    };

    (rewritten, passthrough_query)
}

fn merge_query_params(base_query: Option<&str>, extra_param: Option<&str>) -> Option<String> {
    let mut params: Vec<String> = base_query
        .into_iter()
        .flat_map(|query| query.split('&'))
        .filter(|pair| !pair.is_empty())
        .filter(|pair| !pair.starts_with("alt="))
        .map(ToString::to_string)
        .collect();

    if let Some(extra_param) = extra_param {
        params.push(extra_param.to_string());
    }

    if params.is_empty() {
        None
    } else {
        Some(params.join("&"))
    }
}

fn append_query_to_full_url(base_url: &str, query: Option<&str>) -> String {
    match query {
        Some(query) if !query.is_empty() => {
            if base_url.contains('?') {
                format!("{base_url}&{query}")
            } else {
                format!("{base_url}?{query}")
            }
        }
        _ => base_url.to_string(),
    }
}

#[derive(Clone, Copy)]
enum CodexStandaloneEndpoint {
    AlphaSearch,
    ImagesGenerations,
    ImagesEdits,
}

impl CodexStandaloneEndpoint {
    fn from_effective_endpoint(endpoint: &str) -> Option<Self> {
        match split_endpoint_and_query(endpoint).0 {
            "/alpha/search" => Some(Self::AlphaSearch),
            "/images/generations" => Some(Self::ImagesGenerations),
            "/images/edits" => Some(Self::ImagesEdits),
            _ => None,
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::AlphaSearch => "/alpha/search",
            Self::ImagesGenerations => "/images/generations",
            Self::ImagesEdits => "/images/edits",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::AlphaSearch => "Codex Alpha Search",
            Self::ImagesGenerations => "Codex Images generations",
            Self::ImagesEdits => "Codex Images edits",
        }
    }

    fn full_url_hint(self) -> &'static str {
        match self {
            Self::AlphaSearch => "/responses",
            Self::ImagesGenerations | Self::ImagesEdits => {
                "/responses, /chat/completions, /images/generations, or /images/edits"
            }
        }
    }

    /// Full-URL suffixes that unambiguously locate this endpoint's sibling.
    ///
    /// Order matters: a longer suffix must precede any suffix it ends with
    /// (`/responses/compact` before `/responses`), otherwise the shorter one
    /// wins and the rewrite keeps a stray `/compact` segment.
    fn source_suffixes(self) -> &'static [&'static str] {
        match self {
            Self::AlphaSearch => &["/responses/compact", "/responses"],
            // Both Images routes live next to each other, so a full URL pasted
            // for either one is a valid source for the other.
            Self::ImagesGenerations | Self::ImagesEdits => &[
                "/images/generations",
                "/images/edits",
                "/chat/completions",
                "/responses/compact",
                "/responses",
            ],
        }
    }

    fn source_suffix(self, parsed_path: &str) -> Option<&'static str> {
        // Match the case-insensitive pasted-endpoint check. Only normalize for
        // matching; the rewrite keeps the original URL prefix and query intact.
        let parsed_path = parsed_path.to_ascii_lowercase();
        self.source_suffixes()
            .iter()
            .copied()
            .find(|suffix| parsed_path.ends_with(suffix))
    }

    /// Whether a base URL (full-URL switch off) already ends in one of this
    /// endpoint's source suffixes, i.e. was pasted as a complete endpoint URL.
    fn base_url_is_source_endpoint(self, base_url: &str) -> bool {
        self.source_suffixes()
            .iter()
            .any(|suffix| base_url_is_full_endpoint(base_url, suffix))
    }
}

/// Derive Codex standalone sibling endpoints from a provider configured with a
/// complete Codex-compatible API URL.
///
/// Full-URL mode normally means "use this exact URL". That is correct for the
/// request type it was configured for, but standalone Codex protocols cannot be
/// posted to chat/responses endpoints. Only rewrite URL shapes whose sibling
/// endpoint is unambiguous; opaque full URLs fail closed instead of leaking the
/// payload to an unrelated route.
fn rewrite_codex_standalone_full_url(
    base_url: &str,
    request_query: Option<&str>,
    endpoint: CodexStandaloneEndpoint,
) -> Result<String, ProxyError> {
    let trimmed = base_url.trim();
    let parsed = url::Url::parse(trimmed).map_err(|_| {
        ProxyError::ConfigError(format!("{} requires a valid full URL", endpoint.label()))
    })?;

    // Fragments are never sent in HTTP requests. Drop one before splitting the
    // query so an accidental fragment cannot move the incoming query behind `#`.
    let without_fragment = trimmed
        .split_once('#')
        .map_or(trimmed, |(head, _fragment)| head);
    let (url_without_query, base_query) = without_fragment
        .split_once('?')
        .map_or((without_fragment, None), |(head, query)| {
            (head, Some(query))
        });
    let url_without_query = url_without_query.trim_end_matches('/');

    let parsed_path = parsed.path().trim_end_matches('/').to_string();
    let suffix = endpoint.source_suffix(&parsed_path).ok_or_else(|| {
        ProxyError::ConfigError(format!(
            "{} cannot derive {} from an opaque full URL; use a base URL or a full URL ending in {}",
            endpoint.label(),
            endpoint.path(),
            endpoint.full_url_hint()
        ))
    })?;

    let prefix_len = url_without_query
        .len()
        .checked_sub(suffix.len())
        .ok_or_else(|| ProxyError::ConfigError("Invalid Codex full URL".to_string()))?;
    let mut rewritten = format!("{}{}", &url_without_query[..prefix_len], endpoint.path());

    let request_query = request_query.filter(|query| !query.is_empty());
    let base_query = base_query.filter(|query| !query.is_empty());
    match (base_query, request_query) {
        (Some(base), Some(request)) => rewritten.push_str(&format!("?{base}&{request}")),
        (Some(base), None) => rewritten.push_str(&format!("?{base}")),
        (None, Some(request)) => rewritten.push_str(&format!("?{request}")),
        (None, None) => {}
    }

    Ok(rewritten)
}

fn build_codex_oauth_session_headers(
    session_id: &str,
) -> Vec<(http::HeaderName, http::HeaderValue)> {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return Vec::new();
    }

    let mut headers = Vec::new();
    if let Ok(value) = http::HeaderValue::from_str(session_id) {
        headers.push((http::HeaderName::from_static("session_id"), value.clone()));
        headers.push((http::HeaderName::from_static("x-client-request-id"), value));
    }

    let window_id = format!("{session_id}:0");
    if let Ok(value) = http::HeaderValue::from_str(&window_id) {
        headers.push((http::HeaderName::from_static("x-codex-window-id"), value));
    }

    headers
}

fn reject_proxy_placeholder_for_managed_account_upstream(
    url: &str,
    headers: &http::HeaderMap,
) -> Result<(), ProxyError> {
    if !is_managed_account_upstream_url(url) || !headers_contain_proxy_placeholder(headers) {
        return Ok(());
    }

    Err(ProxyError::AuthError(
        "Managed account proxy auth was not resolved; PROXY_MANAGED must not be sent upstream"
            .to_string(),
    ))
}

fn is_managed_account_upstream_url(url: &str) -> bool {
    let Ok(uri) = url.parse::<http::Uri>() else {
        return false;
    };

    let Some(host) = uri.host().map(str::to_ascii_lowercase) else {
        return false;
    };

    host == "githubcopilot.com"
        || host.ends_with(".githubcopilot.com")
        || (host == "chatgpt.com" && uri.path().starts_with("/backend-api/codex"))
        || (host == "api.x.ai" && uri.path().starts_with("/v1/"))
}

fn headers_contain_proxy_placeholder(headers: &http::HeaderMap) -> bool {
    headers.values().any(|value| {
        value
            .to_str()
            .map(|value| value.contains(PROXY_AUTH_PLACEHOLDER))
            .unwrap_or(false)
    })
}

fn should_preserve_exact_header_case(
    adapter_name: &str,
    provider: &Provider,
    resolved_claude_api_format: Option<&str>,
    is_copilot: bool,
) -> bool {
    if matches!(adapter_name, "Codex" | "Gemini") {
        return false;
    }

    if is_copilot || provider.is_codex_oauth() || provider.is_xai_oauth() {
        return false;
    }

    matches!(resolved_claude_api_format, None | Some("anthropic"))
}

fn is_streaming_request(endpoint: &str, body: &Value, headers: &axum::http::HeaderMap) -> bool {
    if body
        .get("stream")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        return true;
    }

    if endpoint.contains("streamGenerateContent") || endpoint.contains("alt=sse") {
        return true;
    }

    headers
        .get(axum::http::header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .map(|accept| accept.contains("text/event-stream"))
        .unwrap_or(false)
}

#[cfg(test)]
fn should_force_identity_encoding(
    endpoint: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> bool {
    is_streaming_request(endpoint, body, headers)
}

fn map_reqwest_send_error(error: reqwest::Error) -> ProxyError {
    if error.is_timeout() {
        ProxyError::Timeout(format!("上游请求超时: {}", error.without_url()))
    } else if error.is_connect() {
        ProxyError::ForwardFailed(format!("上游连接失败: {}", error.without_url()))
    } else {
        ProxyError::ForwardFailed(format!("上游请求发送失败: {}", error.without_url()))
    }
}

fn summarize_text_for_log(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = normalized.trim();

    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }

    let truncated: String = trimmed.chars().take(max_chars).collect();
    let truncated = truncated.trim_end();
    format!("{truncated}...")
}

fn apply_local_proxy_body_overrides(
    body: &mut Value,
    overrides: &LocalProxyRequestOverrides,
) -> bool {
    let Some(override_body) = overrides.body.as_ref() else {
        return false;
    };

    if !override_body.is_object() {
        log::warn!("[LocalProxyOverrides] Ignoring body override because it is not an object");
        return false;
    }

    merge_json_override(body, override_body)
}

fn merge_json_override(target: &mut Value, patch: &Value) -> bool {
    merge_json_override_inner(target, patch, true)
}

fn merge_json_override_inner(target: &mut Value, patch: &Value, is_top_level: bool) -> bool {
    match (target, patch) {
        (Value::Object(target_map), Value::Object(patch_map)) => {
            let mut changed = false;
            for (key, patch_value) in patch_map {
                if is_top_level && key == "stream" {
                    log::warn!(
                        "[LocalProxyOverrides] Ignoring body override for protected field: stream"
                    );
                    continue;
                }
                match target_map.get_mut(key) {
                    Some(target_value) => {
                        changed |= merge_json_override_inner(target_value, patch_value, false);
                    }
                    None => {
                        target_map.insert(key.clone(), patch_value.clone());
                        changed = true;
                    }
                }
            }
            changed
        }
        (target_value, patch_value) => {
            if target_value == patch_value {
                false
            } else {
                *target_value = patch_value.clone();
                true
            }
        }
    }
}

fn apply_local_proxy_header_overrides(
    headers: &mut http::HeaderMap,
    overrides: Option<&LocalProxyRequestOverrides>,
    is_copilot: bool,
) {
    if is_copilot {
        return;
    }

    let Some(header_overrides) = overrides.map(|overrides| &overrides.headers) else {
        return;
    };

    for (raw_name, raw_value) in header_overrides {
        let header_name = raw_name.trim().to_ascii_lowercase();
        if header_name.is_empty() {
            log::warn!("[LocalProxyOverrides] Ignoring header override with empty name");
            continue;
        }

        let Ok(name) = http::HeaderName::from_bytes(header_name.as_bytes()) else {
            log::warn!("[LocalProxyOverrides] Ignoring invalid header override name: {raw_name}");
            continue;
        };

        if is_protected_local_proxy_override_header(&name) {
            log::debug!(
                "[LocalProxyOverrides] Ignoring protected header override: {}",
                name.as_str()
            );
            continue;
        }

        let Ok(value) = http::HeaderValue::from_str(raw_value) else {
            log::warn!(
                "[LocalProxyOverrides] Ignoring invalid header override value for {}",
                name.as_str()
            );
            continue;
        };

        headers.insert(name, value);
    }
}

fn is_protected_local_proxy_override_header(name: &http::HeaderName) -> bool {
    matches!(
        name.as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "proxy-authorization"
            | "proxy-authenticate"
            | "te"
            | "trailer"
            | "upgrade"
            | "accept-encoding"
            | "content-type"
            | "authorization"
            | "x-api-key"
            | "x-goog-api-key"
            | "chatgpt-account-id"
            | "session_id"
            | "x-client-request-id"
            | "x-codex-window-id"
            | "x-forwarded-host"
            | "x-forwarded-port"
            | "x-forwarded-proto"
            | "forwarded"
            | "cf-connecting-ip"
            | "cf-ipcountry"
            | "cf-ray"
            | "cf-visitor"
            | "true-client-ip"
            | "fastly-client-ip"
            | "x-azure-clientip"
            | "x-azure-fdid"
            | "x-azure-ref"
            | "akamai-origin-hop"
            | "x-akamai-config-log-detail"
            | "x-request-id"
            | "x-correlation-id"
            | "x-trace-id"
            | "x-amzn-trace-id"
            | "x-b3-traceid"
            | "x-b3-spanid"
            | "x-b3-parentspanid"
            | "x-b3-sampled"
            | "traceparent"
            | "tracestate"
    )
}

fn prepare_upstream_request_body(request_body: Value) -> Value {
    canonicalize_value(filter_private_params_with_whitelist(request_body, &[]))
}

fn log_prompt_cache_trace(
    app_type: &AppType,
    provider: &Provider,
    endpoint: &str,
    api_format: Option<&str>,
    body: &Value,
    session_client_provided: bool,
) {
    if !log::log_enabled!(log::Level::Debug) {
        return;
    }

    let prompt_cache_key = body
        .get("prompt_cache_key")
        .and_then(|value| value.as_str())
        .map(|key| format!("present(len={})", key.len()))
        .unwrap_or_else(|| "absent".to_string());
    let store = body
        .get("store")
        .map(value_for_log)
        .unwrap_or_else(|| "absent".to_string());
    let stream = body
        .get("stream")
        .map(value_for_log)
        .unwrap_or_else(|| "absent".to_string());
    let cache_controls = cache_control_summary(body);

    log::debug!(
        "[CacheTrace] app={}, provider={}, endpoint={}, api_format={}, session_client_provided={}, prompt_cache_key={}, store={}, stream={}, instructions_hash={}, system_hash={}, tools_hash={}, input_hash={}, messages_hash={}, include_hash={}, cache_controls={}, body_hash={}",
        app_type.as_str(),
        provider.id,
        // The Gemini endpoint carries ?key=<API_KEY>; redaction strips the query before writing
        // to disk.
        crate::redact_url_for_log(endpoint),
        api_format.unwrap_or("native"),
        session_client_provided,
        prompt_cache_key,
        store,
        stream,
        short_value_hash(body.get("instructions")),
        short_value_hash(body.get("system")),
        short_value_hash(body.get("tools")),
        short_value_hash(body.get("input")),
        short_value_hash(body.get("messages")),
        short_value_hash(body.get("include")),
        cache_controls,
        short_value_hash(Some(body)),
    );
}

fn cache_control_summary(value: &Value) -> String {
    fn walk(value: &Value, count: &mut usize, ttls: &mut std::collections::BTreeSet<String>) {
        match value {
            Value::Object(object) => {
                if let Some(cache_control) = object.get("cache_control") {
                    *count += 1;
                    let ttl = cache_control
                        .get("ttl")
                        .and_then(Value::as_str)
                        .unwrap_or("default");
                    ttls.insert(ttl.to_string());
                }
                for child in object.values() {
                    walk(child, count, ttls);
                }
            }
            Value::Array(items) => {
                for child in items {
                    walk(child, count, ttls);
                }
            }
            _ => {}
        }
    }

    let mut count = 0;
    let mut ttls = std::collections::BTreeSet::new();
    walk(value, &mut count, &mut ttls);
    format!(
        "count={count},ttls={}",
        if ttls.is_empty() {
            "none".to_string()
        } else {
            ttls.into_iter().collect::<Vec<_>>().join("|")
        }
    )
}

fn value_for_log(value: &Value) -> String {
    match value {
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::Null => "null".to_string(),
        Value::Array(values) => format!("array(len={})", values.len()),
        Value::Object(values) => format!("object(len={})", values.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use crate::provider::LocalProxyRequestOverrides;
    use axum::http::header::{HeaderValue, ACCEPT};
    use axum::http::HeaderMap;
    use bytes::Bytes;
    use http::StatusCode;
    use serde_json::json;
    use std::collections::HashMap;
    use std::time::Duration;

    #[test]
    fn opencode_upstream_host_matching() {
        // With or without a port, and subdomains, count as OpenCode; other
        // upstreams must not (they would otherwise gain a stray header).
        for host in ["opencode.ai", "opencode.ai:443", "zen.opencode.ai"] {
            assert!(
                is_opencode_upstream(Some(host)),
                "{host} should be recognised as OpenCode"
            );
        }
        for host in [
            "api.anthropic.com",
            "notopencode.ai",
            "example.com",
            "127.0.0.1:15721",
        ] {
            assert!(
                !is_opencode_upstream(Some(host)),
                "{host} must not be recognised as OpenCode"
            );
        }
        assert!(!is_opencode_upstream(None));
    }

    #[test]
    fn conversation_fingerprint_is_stable_per_conversation() {
        let turn1 = json!({
            "system": "You are an assistant.",
            "messages": [{"role": "user", "content": "first question"}]
        });
        // Later turns of the same conversation append messages; system and the
        // first user message stay put.
        let turn2 = json!({
            "system": "You are an assistant.",
            "messages": [
                {"role": "user", "content": "first question"},
                {"role": "assistant", "content": "answer"},
                {"role": "user", "content": "follow-up"}
            ]
        });
        let other = json!({
            "system": "You are an assistant.",
            "messages": [{"role": "user", "content": "another conversation"}]
        });

        let a = conversation_fingerprint(&turn1).expect("fingerprint");
        let b = conversation_fingerprint(&turn2).expect("fingerprint");
        let c = conversation_fingerprint(&other).expect("fingerprint");
        assert_eq!(a, b, "one conversation must keep a single session id");
        assert_ne!(a, c, "different conversations must not share a session id");
        assert!(
            a.starts_with("ccsw-"),
            "prefix keeps the origin recognisable: {a}"
        );
    }

    #[test]
    fn conversation_fingerprint_requires_conversation_content() {
        assert!(conversation_fingerprint(&json!({"model": "x"})).is_none());
    }

    #[test]
    fn conversation_fingerprint_ignores_cache_control() {
        // Clients move `cache_control` between messages as a conversation grows
        // (Claude Code puts it on the first user message, then on the last one);
        // the session id must not change with it.
        let first = json!({
            "system": "You are an assistant.",
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "text", "text": "hello", "cache_control": {"type": "ephemeral"}}
                ]
            }]
        });
        let later = json!({
            "system": "You are an assistant.",
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "hello"}]},
                {"role": "assistant", "content": "hi"},
                {"role": "user", "content": [
                    {"type": "text", "text": "again", "cache_control": {"type": "ephemeral"}}
                ]}
            ]
        });
        assert_eq!(
            conversation_fingerprint(&first),
            conversation_fingerprint(&later),
            "cache_control placement must not change the session id"
        );
    }

    #[test]
    fn opencode_session_precedence() {
        // native client header > client-provided id > fingerprint > generated id
        assert_eq!(
            pick_opencode_session(Some("native"), Some("client"), Some("fp"), "gen").as_deref(),
            Some("native")
        );
        assert_eq!(
            pick_opencode_session(None, Some("client"), Some("fp"), "gen").as_deref(),
            Some("client")
        );
        assert_eq!(
            pick_opencode_session(None, None, Some("fp"), "gen").as_deref(),
            Some("fp")
        );
        assert_eq!(
            pick_opencode_session(None, None, None, "gen").as_deref(),
            Some("gen")
        );
        // Blank candidates are skipped, and nothing is sent when all are blank.
        assert_eq!(
            pick_opencode_session(Some("   "), None, None, "gen").as_deref(),
            Some("gen")
        );
        assert_eq!(pick_opencode_session(None, None, None, "  "), None);
    }

    #[test]
    fn native_session_header_recognises_real_client_headers() {
        // Claude Code and Codex each send one of these; unknown headers do not count.
        for name in [
            "x-claude-code-session-id",
            "session-id",
            "session_id",
            "x-session-id",
        ] {
            let mut headers = http::HeaderMap::new();
            headers.insert(
                http::HeaderName::from_static(name),
                http::HeaderValue::from_static("abc123"),
            );
            assert_eq!(native_session_header(&headers), Some("abc123"), "{name}");
        }

        let mut blank = http::HeaderMap::new();
        blank.insert(
            http::HeaderName::from_static("session_id"),
            http::HeaderValue::from_static("  "),
        );
        assert_eq!(native_session_header(&blank), None);

        let mut other = http::HeaderMap::new();
        other.insert(
            http::HeaderName::from_static("x-request-id"),
            http::HeaderValue::from_static("ignored"),
        );
        assert_eq!(native_session_header(&other), None);
        assert_eq!(native_session_header(&http::HeaderMap::new()), None);
    }

    fn test_provider_with_type(provider_type: Option<&str>) -> Provider {
        Provider {
            id: "provider-1".to_string(),
            name: "Provider 1".to_string(),
            settings_config: json!({}),
            website_url: None,
            category: None,
            created_at: None,
            sort_index: None,
            notes: None,
            meta: provider_type.map(|value| crate::provider::ProviderMeta {
                provider_type: Some(value.to_string()),
                ..Default::default()
            }),
            icon: None,
            icon_color: None,
            in_failover_queue: false,
        }
    }

    fn test_forwarder(
        non_streaming_timeout: Duration,
        streaming_first_byte_timeout: Duration,
    ) -> RequestForwarder {
        let db = Arc::new(Database::memory().expect("memory db"));

        RequestForwarder {
            router: Arc::new(ProviderRouter::new(db.clone())),
            status: Arc::new(RwLock::new(ProxyStatus::default())),
            current_providers: Arc::new(RwLock::new(HashMap::new())),
            gemini_shadow: Arc::new(GeminiShadowStore::new()),
            codex_chat_history: Arc::new(CodexChatHistoryStore::default()),
            failover_manager: Arc::new(FailoverSwitchManager::new()),
            app_handle: None,
            current_provider_id_at_start: String::new(),
            session_id: String::new(),
            session_client_provided: false,
            rectifier_config: RectifierConfig::default(),
            optimizer_config: OptimizerConfig::default(),
            copilot_optimizer_config: CopilotOptimizerConfig::default(),
            non_streaming_timeout,
            streaming_first_byte_timeout,
            max_attempts: 1,
            stack_request: false,
        }
    }

    #[tokio::test]
    async fn copilot_success_bookkeeping_preserves_actual_upstream_format() {
        for format in [
            Some(CodexUpstreamFormat::NativeResponses),
            Some(CodexUpstreamFormat::ChatCompletions),
            Some(CodexUpstreamFormat::Anthropic),
            None,
        ] {
            let mut forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
            let mut provider = test_provider_with_type(Some("github_copilot"));
            provider.meta.as_mut().unwrap().api_format = Some("openai_chat".to_string());
            forwarder.current_provider_id_at_start = provider.id.clone();
            forwarder.status.write().await.total_requests = 1;
            let response = ProxyResponse::buffered(
                StatusCode::OK,
                HeaderMap::new(),
                Bytes::from_static(b"{}"),
            );

            let result = forwarder
                .finish_success(
                    &provider,
                    "codex",
                    false,
                    (response, None, Some("resolved-model".to_string())),
                    format,
                )
                .await;

            assert_eq!(result.codex_upstream_format, format);
            assert_eq!(result.outbound_model.as_deref(), Some("resolved-model"));
            assert_eq!(result.provider.id, provider.id);
            assert_eq!(result.response.status(), StatusCode::OK);
            let status = forwarder.status.read().await;
            assert_eq!(status.success_requests, 1);
            assert_eq!(status.failover_count, 0);
        }
    }

    #[test]
    fn single_provider_retryable_log_uses_single_provider_code() {
        let error = ProxyError::UpstreamError {
            status: 429,
            body: Some(r#"{"error":{"message":"rate limit exceeded"}}"#.to_string()),
        };

        let (code, message) = build_retryable_failure_log("PackyCode-response", 1, 1, &error);

        assert_eq!(code, log_fwd::SINGLE_PROVIDER_FAILED);
        assert!(message.contains("Provider PackyCode-response 请求失败"));
        assert!(message.contains("上游 HTTP 429"));
        // The upstream error message is kept (truncated) for diagnosing the failure cause.
        assert!(message.contains("rate limit exceeded"));
        assert!(!message.contains("切换下一个"));
    }

    #[test]
    fn multi_provider_retryable_log_keeps_failover_wording() {
        let error = ProxyError::Timeout("upstream timed out after 30s".to_string());

        let (code, message) = build_retryable_failure_log("primary", 1, 3, &error);

        assert_eq!(code, log_fwd::PROVIDER_FAILED_RETRY);
        assert!(message.contains("继续尝试下一个 (1/3)"));
        assert!(message.contains("请求超时"));
    }

    #[test]
    fn single_provider_has_no_terminal_all_failed_log() {
        assert!(build_terminal_failure_log(1, 1, None).is_none());
    }

    #[test]
    fn multi_provider_terminal_log_contains_last_error_summary() {
        let error = ProxyError::ForwardFailed("connection reset by peer".to_string());

        let (code, message) =
            build_terminal_failure_log(2, 2, Some(&error)).expect("expected terminal log");

        assert_eq!(code, log_fwd::ALL_PROVIDERS_FAILED);
        assert!(message.contains("已尝试 2/2 个 Provider，均失败"));
        assert!(message.contains("connection reset by peer"));
    }

    #[test]
    fn summarize_text_for_log_collapses_whitespace_and_truncates() {
        let summary = summarize_text_for_log("line1\n\n line2   line3", 12);

        assert_eq!(summary, "line1 line2...");
    }

    #[test]
    fn canonical_json_sorts_object_keys_for_cache_trace_hashes() {
        let left = json!({
            "tools": [
                {
                    "parameters": {
                        "properties": {
                            "b": {"type": "string"},
                            "a": {"type": "number"}
                        },
                        "type": "object"
                    },
                    "name": "lookup"
                }
            ]
        });
        let right = json!({
            "tools": [
                {
                    "name": "lookup",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "a": {"type": "number"},
                            "b": {"type": "string"}
                        }
                    }
                }
            ]
        });

        assert_eq!(
            crate::proxy::json_canonical::canonical_json_string(&left),
            crate::proxy::json_canonical::canonical_json_string(&right)
        );
        assert_eq!(
            short_value_hash(Some(&left)),
            short_value_hash(Some(&right))
        );
    }

    #[test]
    fn prepare_upstream_request_body_filters_private_fields_and_canonicalizes_order() {
        let body = json!({
            "z": 1,
            "_internal": "drop",
            "tools": [
                {
                    "name": "lookup",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "_id": {
                                "_private_note": "drop",
                                "type": "string"
                            },
                            "b": {"type": "number"},
                            "a": {"type": "string"}
                        }
                    }
                }
            ],
            "a": 2
        });

        let prepared = prepare_upstream_request_body(body);

        assert!(prepared.get("_internal").is_none());
        assert!(prepared["tools"][0]["parameters"]["properties"]
            .get("_id")
            .is_some());
        assert!(prepared["tools"][0]["parameters"]["properties"]["_id"]
            .get("_private_note")
            .is_none());
        assert_eq!(
            serde_json::to_string(&prepared).unwrap(),
            r#"{"a":2,"tools":[{"name":"lookup","parameters":{"properties":{"_id":{"type":"string"},"a":{"type":"string"},"b":{"type":"number"}},"type":"object"}}],"z":1}"#
        );
    }

    #[test]
    fn local_proxy_body_overrides_deep_merge_final_body_without_stream() {
        let mut body = json!({
            "model": "before",
            "stream": false,
            "metadata": {
                "keep": true,
                "temperature": 1
            },
            "messages": [{ "role": "user", "content": "hello" }]
        });
        let overrides = LocalProxyRequestOverrides {
            headers: HashMap::new(),
            body: Some(json!({
                "model": "after",
                "stream": true,
                "metadata": {
                    "temperature": 0.2,
                    "top_p": 0.9
                },
                "messages": []
            })),
        };

        assert!(apply_local_proxy_body_overrides(&mut body, &overrides));

        assert_eq!(body["model"], "after");
        assert_eq!(body["stream"], false);
        assert_eq!(body["metadata"]["keep"], true);
        assert_eq!(body["metadata"]["temperature"], 0.2);
        assert_eq!(body["metadata"]["top_p"], 0.9);
        assert_eq!(body["messages"], json!([]));
    }

    #[test]
    fn local_proxy_header_overrides_replace_allowed_headers_only() {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::USER_AGENT,
            http::HeaderValue::from_static("original"),
        );
        headers.insert(
            http::header::AUTHORIZATION,
            http::HeaderValue::from_static("Bearer good"),
        );
        headers.insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/json"),
        );

        let overrides = LocalProxyRequestOverrides {
            headers: HashMap::from([
                ("User-Agent".to_string(), "custom".to_string()),
                ("X-Test".to_string(), "ok".to_string()),
                ("Authorization".to_string(), "Bearer bad".to_string()),
                ("Content-Type".to_string(), "text/plain".to_string()),
                ("X-Bad".to_string(), "bad\nvalue".to_string()),
            ]),
            body: None,
        };

        apply_local_proxy_header_overrides(&mut headers, Some(&overrides), false);

        assert_eq!(
            headers
                .get(http::header::USER_AGENT)
                .and_then(|value| value.to_str().ok()),
            Some("custom")
        );
        assert_eq!(
            headers
                .get(http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer good")
        );
        assert_eq!(
            headers
                .get(http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("application/json")
        );
        assert_eq!(
            headers.get("x-test").and_then(|value| value.to_str().ok()),
            Some("ok")
        );
        assert!(headers.get("x-bad").is_none());
    }

    #[test]
    fn local_proxy_header_overrides_are_skipped_for_copilot() {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::USER_AGENT,
            http::HeaderValue::from_static("copilot"),
        );
        let overrides = LocalProxyRequestOverrides {
            headers: HashMap::from([("User-Agent".to_string(), "custom".to_string())]),
            body: None,
        };

        apply_local_proxy_header_overrides(&mut headers, Some(&overrides), true);

        assert_eq!(
            headers
                .get(http::header::USER_AGENT)
                .and_then(|value| value.to_str().ok()),
            Some("copilot")
        );
    }

    #[tokio::test]
    async fn non_streaming_success_is_buffered_before_marking_provider_successful() {
        let forwarder = test_forwarder(Duration::from_secs(1), Duration::from_secs(1));
        let response = ProxyResponse::streamed(
            StatusCode::OK,
            HeaderMap::new(),
            futures::stream::once(async {
                tokio::time::sleep(Duration::from_millis(10)).await;
                Ok::<Bytes, std::io::Error>(Bytes::from_static(b"{\"ok\":true}"))
            }),
        );

        let prepared = forwarder
            .prepare_success_response_for_failover(response, false)
            .await
            .expect("response should be buffered");

        assert_eq!(
            prepared
                .bytes_with_limit(MAX_RESPONSE_BODY_BYTES)
                .await
                .unwrap(),
            Bytes::from_static(b"{\"ok\":true}")
        );
    }

    #[tokio::test]
    async fn non_streaming_body_read_error_is_retryable_before_success_record() {
        let forwarder = test_forwarder(Duration::from_secs(1), Duration::from_secs(1));
        let response = ProxyResponse::streamed(
            StatusCode::OK,
            HeaderMap::new(),
            futures::stream::once(async {
                Err::<Bytes, std::io::Error>(std::io::Error::other("body boom"))
            }),
        );

        let err = match forwarder
            .prepare_success_response_for_failover(response, false)
            .await
        {
            Ok(_) => panic!("body read errors should fail the attempt"),
            Err(err) => err,
        };

        assert!(matches!(err, ProxyError::ForwardFailed(_)));
    }

    #[tokio::test]
    async fn streaming_success_primes_first_chunk_and_replays_it() {
        let forwarder = test_forwarder(Duration::from_secs(1), Duration::from_secs(1));
        let response = ProxyResponse::streamed(
            StatusCode::OK,
            HeaderMap::new(),
            futures::stream::iter(vec![
                Ok::<Bytes, std::io::Error>(Bytes::from_static(b"first")),
                Ok::<Bytes, std::io::Error>(Bytes::from_static(b"second")),
            ]),
        );

        let prepared = forwarder
            .prepare_success_response_for_failover(response, true)
            .await
            .expect("stream should be primed");

        assert_eq!(
            prepared
                .bytes_with_limit(MAX_RESPONSE_BODY_BYTES)
                .await
                .unwrap(),
            Bytes::from_static(b"firstsecond")
        );
    }

    #[tokio::test]
    async fn streaming_first_chunk_error_is_retryable_before_success_record() {
        let forwarder = test_forwarder(Duration::from_secs(1), Duration::from_secs(1));
        let response = ProxyResponse::streamed(
            StatusCode::OK,
            HeaderMap::new(),
            futures::stream::once(async {
                Err::<Bytes, std::io::Error>(std::io::Error::other("first chunk boom"))
            }),
        );

        let err = match forwarder
            .prepare_success_response_for_failover(response, true)
            .await
        {
            Ok(_) => panic!("first chunk errors should fail the attempt"),
            Err(err) => err,
        };

        assert!(matches!(err, ProxyError::ForwardFailed(_)));
    }

    #[test]
    fn codex_oauth_session_headers_match_codex_cache_identity() {
        let headers = build_codex_oauth_session_headers("session-123");
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(name, value);
        }

        assert_eq!(
            map.get("session_id"),
            Some(&HeaderValue::from_static("session-123"))
        );
        assert_eq!(
            map.get("x-client-request-id"),
            Some(&HeaderValue::from_static("session-123"))
        );
        assert_eq!(
            map.get("x-codex-window-id"),
            Some(&HeaderValue::from_static("session-123:0"))
        );
    }

    #[test]
    fn managed_account_upstream_rejects_proxy_managed_placeholder_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_static("Bearer PROXY_MANAGED"),
        );

        let err = reject_proxy_placeholder_for_managed_account_upstream(
            "https://api.githubcopilot.com/chat/completions",
            &headers,
        )
        .expect_err("placeholder should be rejected before upstream");

        assert!(matches!(
            err,
            ProxyError::AuthError(message) if message.contains("PROXY_MANAGED")
        ));

        let xai_err = reject_proxy_placeholder_for_managed_account_upstream(
            "https://api.x.ai/v1/responses",
            &headers,
        )
        .expect_err("xAI placeholder should be rejected before upstream");
        assert!(matches!(
            xai_err,
            ProxyError::AuthError(message) if message.contains("PROXY_MANAGED")
        ));
    }

    #[test]
    fn codex_oauth_upstream_rejects_proxy_managed_placeholder_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_static("Bearer PROXY_MANAGED"),
        );

        let err = reject_proxy_placeholder_for_managed_account_upstream(
            "https://chatgpt.com/backend-api/codex/responses",
            &headers,
        )
        .expect_err("placeholder should be rejected before upstream");

        assert!(matches!(
            err,
            ProxyError::AuthError(message) if message.contains("PROXY_MANAGED")
        ));
    }

    #[test]
    fn non_managed_upstream_allows_proxy_managed_placeholder_guard() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_static("Bearer PROXY_MANAGED"),
        );

        reject_proxy_placeholder_for_managed_account_upstream(
            "https://api.example.com/v1/messages",
            &headers,
        )
        .expect("guard is scoped to managed-account upstreams");
    }

    #[test]
    fn exact_header_case_preserved_for_native_claude_only() {
        let provider = test_provider_with_type(None);

        assert!(should_preserve_exact_header_case(
            "Claude",
            &provider,
            Some("anthropic"),
            false
        ));
        assert!(!should_preserve_exact_header_case(
            "Claude",
            &provider,
            Some("openai_responses"),
            false
        ));
        assert!(!should_preserve_exact_header_case(
            "Codex", &provider, None, false
        ));
        assert!(!should_preserve_exact_header_case(
            "Gemini", &provider, None, false
        ));
    }

    #[test]
    fn exact_header_case_skipped_for_codex_oauth_and_copilot() {
        let codex_oauth = test_provider_with_type(Some("codex_oauth"));
        let copilot = test_provider_with_type(Some("github_copilot"));

        assert!(!should_preserve_exact_header_case(
            "Claude",
            &codex_oauth,
            Some("openai_responses"),
            false
        ));
        assert!(!should_preserve_exact_header_case(
            "Claude",
            &copilot,
            Some("openai_chat"),
            true
        ));
    }

    #[test]
    fn rewrite_claude_transform_endpoint_strips_beta_for_chat_completions() {
        let (endpoint, passthrough_query) = rewrite_claude_transform_endpoint(
            "/v1/messages?beta=true&foo=bar",
            "openai_chat",
            false,
            &json!({ "model": "gpt-5.4" }),
        );

        assert_eq!(endpoint, "/v1/chat/completions?foo=bar");
        assert_eq!(passthrough_query.as_deref(), Some("foo=bar"));
    }

    #[test]
    fn rewrite_claude_transform_endpoint_strips_beta_for_responses() {
        let (endpoint, passthrough_query) = rewrite_claude_transform_endpoint(
            "/claude/v1/messages?beta=true&x-id=1",
            "openai_responses",
            false,
            &json!({ "model": "gpt-5.4" }),
        );

        assert_eq!(endpoint, "/v1/responses?x-id=1");
        assert_eq!(passthrough_query.as_deref(), Some("x-id=1"));
    }

    #[test]
    fn rewrite_codex_responses_endpoint_to_chat_preserves_query() {
        let (endpoint, passthrough_query) =
            rewrite_codex_responses_endpoint_to_chat("/v1/responses?foo=bar");

        assert_eq!(endpoint, "/chat/completions?foo=bar");
        assert_eq!(passthrough_query.as_deref(), Some("foo=bar"));
    }

    #[test]
    fn prepend_claude_code_system_prompt_from_string() {
        let mut body = json!({ "system": "You are a Codex agent." });
        prepend_claude_code_system_prompt(&mut body);
        let system = body["system"].as_array().unwrap();
        assert_eq!(system[0]["text"], CLAUDE_CODE_SYSTEM_IDENTITY);
        assert_eq!(system[1]["text"], "You are a Codex agent.");
    }

    #[test]
    fn prepend_claude_code_system_prompt_when_absent() {
        let mut body = json!({});
        prepend_claude_code_system_prompt(&mut body);
        let system = body["system"].as_array().unwrap();
        assert_eq!(system.len(), 1);
        assert_eq!(system[0]["text"], CLAUDE_CODE_SYSTEM_IDENTITY);
    }

    #[test]
    fn prepend_claude_code_system_prompt_is_idempotent() {
        let mut body = json!({ "system": "orig" });
        prepend_claude_code_system_prompt(&mut body);
        prepend_claude_code_system_prompt(&mut body);
        let system = body["system"].as_array().unwrap();
        assert_eq!(system.len(), 2);
        assert_eq!(system[0]["text"], CLAUDE_CODE_SYSTEM_IDENTITY);
        assert_eq!(system[1]["text"], "orig");
    }

    #[test]
    fn rewrite_codex_responses_endpoint_to_anthropic_preserves_query() {
        let (endpoint, passthrough_query) =
            rewrite_codex_responses_endpoint_to_anthropic("/responses?x=1");
        assert_eq!(endpoint, "/v1/messages?x=1");
        assert_eq!(passthrough_query.as_deref(), Some("x=1"));

        let (endpoint, _) = rewrite_codex_responses_endpoint_to_anthropic("/v1/responses");
        assert_eq!(endpoint, "/v1/messages");
    }

    #[test]
    fn codex_anthropic_full_endpoint_guard_avoids_double_messages() {
        // On the Codex→Anthropic path a base URL already ending in `/v1/messages` (switch
        // off) must be treated as a full endpoint by the real `base_url_is_full_endpoint`.

        // Without the guard, build_url would concatenate the pasted endpoint with the
        // rewritten `/v1/messages` target, producing a broken double suffix.
        use super::super::providers::ProviderAdapter;
        let doubled = super::super::providers::CodexAdapter::new()
            .build_url("https://host.example/v1/messages", "/v1/messages");
        assert_eq!(doubled, "https://host.example/v1/messages/v1/messages");

        // With the guard, the pasted URL is used verbatim (plus preserved query). Includes
        // query/fragment/whitespace suffixes, which must not hide the endpoint (fix: a base
        // like `.../v1/messages?beta=true` previously evaded the suffix check).
        for base in [
            "https://host.example/v1/messages",
            "https://host.example/v1/messages/",
            "https://host.example/api/v1/messages", // prefixed gateway
            "https://host.example/v1/messages?beta=true",
            "https://host.example/v1/messages/?beta=true",
            "https://host.example/v1/messages#frag",
            "  https://host.example/v1/messages  ",
        ] {
            assert!(
                base_url_is_full_endpoint(base, "/v1/messages"),
                "expected full-endpoint match: {base:?}"
            );
        }
        assert_eq!(
            append_query_to_full_url("https://host.example/v1/messages", Some("x=1")),
            "https://host.example/v1/messages?x=1"
        );
        // A base URL that already carries its own query is preserved verbatim (no double
        // `/v1/messages`, query kept).
        assert_eq!(
            append_query_to_full_url("https://host.example/v1/messages?beta=true", None),
            "https://host.example/v1/messages?beta=true"
        );

        // A non-endpoint base (origin/prefix) must NOT match, so build_url still appends.
        assert!(!base_url_is_full_endpoint(
            "https://host.example",
            "/v1/messages"
        ));
        assert!(!base_url_is_full_endpoint(
            "https://host.example/v1",
            "/v1/messages"
        ));
        // The shared helper also backs the Chat path's `/chat/completions` guard.
        assert!(base_url_is_full_endpoint(
            "https://host.example/v1/chat/completions?api-version=2024",
            "/chat/completions"
        ));
    }

    #[test]
    fn codex_client_fingerprint_headers_are_dropped_for_anthropic_upstreams() {
        // Codex/OpenAI fingerprints a native Claude Code client never sends → must drop.
        for header in [
            "originator",
            "session_id",
            "session-id",
            "thread-id",
            "conversation_id",
            "chatgpt-account-id",
            "x-openai-subagent",
            "x-client-request-id",
            "x-codex-window-id",
            "openai-beta",
            "openai-organization",
            "openai-project",
            "version",
            "x-stainless-lang",
            "x-stainless-runtime",
            "x-codex-turn-id",
            // Identity headers from the ChatGPT logged-in state must likewise not be carried out
            // when a Stack request is sent to a third party.
            "x-oai-attestation",
            "x-openai-fedramp",
            "x-openai-account-routing-override",
            "x-openai-memgen-request",
            "x-openai-internal-codex-responses-lite",
            "x-responsesapi-include-timing-metrics",
        ] {
            assert!(
                is_codex_client_fingerprint_header(header),
                "expected {header} to be dropped while impersonating Claude Code"
            );
        }

        // Headers a real Claude Code client sends (or that the forwarder rebuilds) must
        // NOT be caught by the denylist.
        for header in [
            "anthropic-version",
            "anthropic-beta",
            "user-agent",
            "accept",
            "content-type",
            "x-app",
        ] {
            assert!(
                !is_codex_client_fingerprint_header(header),
                "{header} must be preserved while impersonating Claude Code"
            );
        }
    }

    #[test]
    fn codex_anthropic_2xx_error_envelope_is_detected_for_failover() {
        let body = br#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#;
        assert_eq!(
            codex_anthropic_error_envelope_message(body).as_deref(),
            Some("overloaded_error: busy")
        );
        assert!(
            codex_anthropic_error_envelope_message(br#"{"type":"message","content":[]}"#).is_none()
        );
    }

    #[test]
    fn responses_2xx_failure_is_detected_for_failover() {
        assert_eq!(
            responses_error_envelope_message(
                br#"{"status":"failed","error":{"type":"server_error","message":"busy"},"output":[]}"#
            )
            .as_deref(),
            Some("server_error: busy")
        );
        assert_eq!(
            responses_error_envelope_message(br#"{"status":"cancelled","output":[]}"#).as_deref(),
            Some("cancelled: response generation was cancelled")
        );
        assert!(responses_error_envelope_message(
            br#"{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[]}"#
        )
        .is_none());
        assert!(responses_error_envelope_message(
            br#"{"status":"completed","error":null,"output":[]}"#
        )
        .is_none());
    }

    #[test]
    fn responses_stream_start_semantic_failure_is_retryable() {
        let created = concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}"
        );
        assert!(inspect_responses_start_event(created).is_none());

        let failed = concat!(
            "event: response.failed\n",
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"type\":\"server_error\",\"message\":\"boom\"}}}"
        );
        assert!(matches!(
            inspect_responses_start_event(failed),
            Some(Err(ProxyError::TransformError(message))) if message.contains("boom")
        ));

        let delta = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}"
        );
        assert!(matches!(inspect_responses_start_event(delta), Some(Ok(()))));
    }

    #[test]
    fn responses_stream_start_accepts_unlabelled_whole_json() {
        assert!(matches!(
            inspect_responses_json_document(
                r#"{
                    "status": "completed",

                    "output": []
                }"#
            ),
            Some(Ok(()))
        ));
        assert!(inspect_responses_json_document(r#"{"status":"completed""#).is_none());

        let failed = inspect_responses_json_document(
            r#"{"status":"failed","error":{"message":"backend unavailable"}}"#,
        );
        assert!(
            matches!(failed, Some(Err(ProxyError::TransformError(message))) if message.contains("backend unavailable"))
        );
    }

    #[test]
    fn codex_anthropic_cache_is_default_on_but_honors_sub_switch() {
        let default = codex_anthropic_cache_config(&OptimizerConfig::default());
        assert!(default.enabled);
        assert!(default.cache_injection);

        let disabled = codex_anthropic_cache_config(&OptimizerConfig {
            cache_injection: false,
            ..OptimizerConfig::default()
        });
        assert!(disabled.enabled);
        assert!(!disabled.cache_injection);
    }

    #[test]
    fn invalid_client_history_is_not_retryable() {
        let forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        let provider = test_provider_with_type(None);
        assert_eq!(
            forwarder.categorize_proxy_error(
                &ProxyError::InvalidRequest("invalid historical tool arguments".to_string()),
                &provider,
            ),
            ErrorCategory::NonRetryable
        );
    }

    #[test]
    fn official_codex_failures_are_not_retryable() {
        let forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        let mut provider = test_provider_with_type(None);
        provider.id = "codex-official".to_string();
        provider.category = Some("official".to_string());

        for error in [
            ProxyError::AuthError("restart Codex".to_string()),
            ProxyError::UpstreamError {
                status: 401,
                body: None,
            },
            ProxyError::UpstreamError {
                status: 403,
                body: None,
            },
            ProxyError::UpstreamError {
                status: 429,
                body: None,
            },
            ProxyError::Timeout("timeout".to_string()),
        ] {
            assert_eq!(
                forwarder.categorize_proxy_error(&error, &provider),
                ErrorCategory::NonRetryable
            );
        }
    }

    #[test]
    fn xai_oauth_token_auth_failures_are_not_retryable() {
        let forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        let provider = test_provider_with_type(Some("xai_oauth"));

        // Failing to get the token locally = account-level problem (needs logging in again),
        // failover doesn't help
        assert_eq!(
            forwarder.categorize_proxy_error(
                &ProxyError::AuthError("xAI OAuth 认证失败".to_string()),
                &provider,
            ),
            ErrorCategory::NonRetryable
        );
        // Upstream 401/403 stay Retryable: another provider may hold a usable key
        assert_eq!(
            forwarder.categorize_proxy_error(
                &ProxyError::UpstreamError {
                    status: 401,
                    body: None,
                },
                &provider,
            ),
            ErrorCategory::Retryable
        );
    }

    #[test]
    fn official_codex_rejects_stale_proxy_placeholder_with_restart_hint() {
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer PROXY_MANAGED"),
        );
        let mut provider = test_provider_with_type(None);
        provider.id = "codex-official".to_string();
        provider.category = Some("official".to_string());
        let error = validate_codex_official_authorization(&headers, &provider, None, None)
            .expect_err("stale placeholder must be rejected");
        assert!(matches!(
            error,
            ProxyError::AuthError(message)
                if message.contains("重启 Codex") && message.contains("新建会话")
        ));
    }

    #[test]
    fn managed_codex_official_rejects_a_different_session_account() {
        let mut provider = test_provider_with_type(Some("codex_oauth"));
        provider.category = Some("official".to_string());
        provider.meta.as_mut().expect("provider meta").auth_binding =
            Some(crate::provider::AuthBinding {
                source: crate::provider::AuthBindingSource::ManagedAccount,
                auth_provider: Some("codex_oauth".to_string()),
                account_id: Some("local-account-b".to_string()),
            });

        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer account-a-token"),
        );
        headers.insert(
            "chatgpt-account-id",
            HeaderValue::from_static("workspace-shared"),
        );
        let error = validate_codex_official_authorization(
            &headers,
            &provider,
            Some("workspace-shared"),
            Some(false),
        )
        .expect_err("another user's bearer in the same workspace must be rejected");
        assert!(matches!(error, ProxyError::AuthError(message) if message.contains("重启 Codex")));

        validate_codex_official_authorization(
            &headers,
            &provider,
            Some("workspace-shared"),
            Some(true),
        )
        .expect("the selected account may pass through");
    }

    #[test]
    fn rewrite_codex_responses_compact_endpoint_to_chat_preserves_query() {
        let (endpoint, passthrough_query) =
            rewrite_codex_responses_endpoint_to_chat("/v1/responses/compact?foo=bar");

        assert_eq!(endpoint, "/chat/completions?foo=bar");
        assert_eq!(passthrough_query.as_deref(), Some("foo=bar"));
    }

    #[test]
    fn rewrite_claude_transform_endpoint_uses_copilot_path() {
        let (endpoint, passthrough_query) = rewrite_claude_transform_endpoint(
            "/v1/messages?beta=true&x-id=1",
            "anthropic",
            true,
            &json!({ "model": "claude-sonnet-4-6" }),
        );

        assert_eq!(endpoint, "/chat/completions?x-id=1");
        assert_eq!(passthrough_query.as_deref(), Some("x-id=1"));
    }

    #[test]
    fn rewrite_claude_transform_endpoint_uses_copilot_responses_path() {
        let (endpoint, passthrough_query) = rewrite_claude_transform_endpoint(
            "/v1/messages?beta=true&x-id=1",
            "openai_responses",
            true,
            &json!({ "model": "gpt-5.4" }),
        );

        assert_eq!(endpoint, "/v1/responses?x-id=1");
        assert_eq!(passthrough_query.as_deref(), Some("x-id=1"));
    }

    #[test]
    fn rewrite_claude_transform_endpoint_maps_gemini_generate_content() {
        let (endpoint, passthrough_query) = rewrite_claude_transform_endpoint(
            "/v1/messages?beta=true&x-id=1",
            "gemini_native",
            false,
            &json!({ "model": "gemini-2.5-pro" }),
        );

        assert_eq!(
            endpoint,
            "/v1beta/models/gemini-2.5-pro:generateContent?x-id=1"
        );
        assert_eq!(passthrough_query.as_deref(), Some("x-id=1"));
    }

    /// Regression: body.model arriving as the resource-name form
    /// `models/gemini-2.5-pro` must not produce a doubled
    /// `/v1beta/models/models/...` path.
    #[test]
    fn rewrite_claude_transform_endpoint_strips_gemini_model_resource_prefix() {
        let (endpoint, _) = rewrite_claude_transform_endpoint(
            "/v1/messages",
            "gemini_native",
            false,
            &json!({ "model": "models/gemini-2.5-pro" }),
        );

        assert_eq!(endpoint, "/v1beta/models/gemini-2.5-pro:generateContent");
    }

    #[test]
    fn rewrite_claude_transform_endpoint_maps_gemini_streaming() {
        let (endpoint, passthrough_query) = rewrite_claude_transform_endpoint(
            "/v1/messages?beta=true",
            "gemini_native",
            false,
            &json!({ "model": "gemini-2.5-flash", "stream": true }),
        );

        assert_eq!(
            endpoint,
            "/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(passthrough_query.as_deref(), Some("alt=sse"));
    }

    #[test]
    fn append_query_to_full_url_preserves_existing_query_string() {
        let url = append_query_to_full_url("https://relay.example/api?foo=bar", Some("x-id=1"));

        assert_eq!(url, "https://relay.example/api?foo=bar&x-id=1");
    }

    #[test]
    fn alpha_search_rewrites_known_full_responses_urls() {
        let cases = [
            (
                "https://relay.example/Gateway/%2F/v1/Responses/Compact/?api-version=CaseValue#fragment",
                "https://relay.example/Gateway/%2F/v1/alpha/search?api-version=CaseValue&client_version=0.144.6",
            ),
            (
                "https://relay.example/v1/responses",
                "https://relay.example/v1/alpha/search?client_version=0.144.6",
            ),
            (
                "https://relay.example/backend-api/codex/responses/compact/",
                "https://relay.example/backend-api/codex/alpha/search?client_version=0.144.6",
            ),
            (
                "https://relay.example/custom/%2F/v1/responses?api-version=2026-07",
                "https://relay.example/custom/%2F/v1/alpha/search?api-version=2026-07&client_version=0.144.6",
            ),
        ];

        for (base_url, expected) in cases {
            assert_eq!(
                rewrite_codex_standalone_full_url(
                    base_url,
                    Some("client_version=0.144.6"),
                    CodexStandaloneEndpoint::AlphaSearch,
                )
                .expect("known Responses full URL should be rewritable"),
                expected
            );
        }
    }

    #[test]
    fn images_generations_rewrites_known_full_codex_urls() {
        let cases = [
            (
                "https://relay.example/Gateway/v1/Images/Edits/?api-version=CaseValue#fragment",
                "https://relay.example/Gateway/v1/images/generations?api-version=CaseValue&client_version=0.145.0",
            ),
            (
                "https://relay.example/v1/responses",
                "https://relay.example/v1/images/generations?client_version=0.145.0",
            ),
            (
                "https://relay.example/backend-api/codex/responses/compact/",
                "https://relay.example/backend-api/codex/images/generations?client_version=0.145.0",
            ),
            (
                "https://relay.example/custom/%2F/v1/responses?api-version=2026-07",
                "https://relay.example/custom/%2F/v1/images/generations?api-version=2026-07&client_version=0.145.0",
            ),
            (
                "https://relay.example/v1/chat/completions?api-version=2026-07",
                "https://relay.example/v1/images/generations?api-version=2026-07&client_version=0.145.0",
            ),
            (
                "https://relay.example/v1/images/edits",
                "https://relay.example/v1/images/generations?client_version=0.145.0",
            ),
        ];

        for (base_url, expected) in cases {
            assert_eq!(
                rewrite_codex_standalone_full_url(
                    base_url,
                    Some("client_version=0.145.0"),
                    CodexStandaloneEndpoint::ImagesGenerations,
                )
                .expect("known Codex full URL should be rewritable"),
                expected
            );
        }
    }

    #[test]
    fn images_generations_preserves_existing_full_images_url() {
        let url = rewrite_codex_standalone_full_url(
            "https://relay.example/v1/images/generations?api-version=2026-07",
            Some("client_version=0.145.0"),
            CodexStandaloneEndpoint::ImagesGenerations,
        )
        .expect("full Images URL should be preserved");

        assert_eq!(
            url,
            "https://relay.example/v1/images/generations?api-version=2026-07&client_version=0.145.0"
        );
    }

    #[test]
    fn images_generations_rejects_opaque_full_url_instead_of_misrouting_payload() {
        let error = rewrite_codex_standalone_full_url(
            "https://relay.example/custom/rpc-endpoint",
            Some("client_version=0.145.0"),
            CodexStandaloneEndpoint::ImagesGenerations,
        )
        .expect_err("opaque endpoint must fail closed");

        assert!(matches!(
            error,
            ProxyError::ConfigError(message)
                if message.contains("cannot derive /images/generations")
        ));
    }

    #[test]
    fn codex_standalone_endpoint_recognizes_images_edits() {
        assert!(matches!(
            CodexStandaloneEndpoint::from_effective_endpoint(
                "/images/edits?client_version=0.145.0"
            ),
            Some(CodexStandaloneEndpoint::ImagesEdits)
        ));
        // Codex ImageGen never calls the variations route; keep it unrouted.
        assert!(CodexStandaloneEndpoint::from_effective_endpoint("/images/variations").is_none());
    }

    #[test]
    fn images_edits_rewrites_known_full_codex_urls() {
        let cases = [
            (
                "https://relay.example/Gateway/v1/Chat/Completions/?api-version=CaseValue#fragment",
                "https://relay.example/Gateway/v1/images/edits?api-version=CaseValue&client_version=0.145.0",
            ),
            (
                "https://relay.example/v1/responses",
                "https://relay.example/v1/images/edits?client_version=0.145.0",
            ),
            (
                "https://relay.example/backend-api/codex/responses/compact/",
                "https://relay.example/backend-api/codex/images/edits?client_version=0.145.0",
            ),
            (
                "https://relay.example/v1/chat/completions?api-version=2026-07",
                "https://relay.example/v1/images/edits?api-version=2026-07&client_version=0.145.0",
            ),
            (
                "https://relay.example/v1/images/generations?api-version=2026-07",
                "https://relay.example/v1/images/edits?api-version=2026-07&client_version=0.145.0",
            ),
        ];

        for (base_url, expected) in cases {
            assert_eq!(
                rewrite_codex_standalone_full_url(
                    base_url,
                    Some("client_version=0.145.0"),
                    CodexStandaloneEndpoint::ImagesEdits,
                )
                .expect("known Codex full URL should be rewritable"),
                expected
            );
        }
    }

    #[test]
    fn images_edits_preserves_existing_full_edits_url() {
        let url = rewrite_codex_standalone_full_url(
            "https://relay.example/v1/images/edits?api-version=2026-07",
            Some("client_version=0.145.0"),
            CodexStandaloneEndpoint::ImagesEdits,
        )
        .expect("full Images edits URL should be preserved");

        assert_eq!(
            url,
            "https://relay.example/v1/images/edits?api-version=2026-07&client_version=0.145.0"
        );
    }

    #[test]
    fn images_edits_rejects_opaque_full_url_instead_of_misrouting_payload() {
        let error = rewrite_codex_standalone_full_url(
            "https://relay.example/custom/rpc-endpoint",
            Some("client_version=0.145.0"),
            CodexStandaloneEndpoint::ImagesEdits,
        )
        .expect_err("opaque endpoint must fail closed");

        assert!(matches!(
            error,
            ProxyError::ConfigError(message)
                if message.contains("cannot derive /images/edits")
        ));
    }

    #[test]
    fn alpha_search_rejects_opaque_full_url_instead_of_misrouting_payload() {
        let error = rewrite_codex_standalone_full_url(
            "https://relay.example/custom/rpc-endpoint",
            Some("client_version=0.144.6"),
            CodexStandaloneEndpoint::AlphaSearch,
        )
        .expect_err("opaque endpoint must fail closed");

        assert!(matches!(
            error,
            ProxyError::ConfigError(message)
                if message.contains("cannot derive /alpha/search")
        ));
    }

    #[test]
    fn build_gemini_native_url_uses_origin_when_base_ends_with_v1beta() {
        let url = crate::proxy::gemini_url::build_gemini_native_url(
            "https://generativelanguage.googleapis.com/v1beta",
            "/v1beta/models/gemini-2.5-pro:generateContent",
        );

        assert_eq!(
            url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent"
        );
    }

    #[test]
    fn build_gemini_native_url_uses_origin_when_base_already_contains_models_prefix() {
        let url = crate::proxy::gemini_url::build_gemini_native_url(
            "https://generativelanguage.googleapis.com/v1beta/models",
            "/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse",
        );

        assert_eq!(
            url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn resolve_gemini_native_url_keeps_opaque_full_url_as_is() {
        let url = crate::proxy::gemini_url::resolve_gemini_native_url(
            "https://relay.example/custom/generate-content",
            "/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse",
            true,
        );

        assert_eq!(url, "https://relay.example/custom/generate-content?alt=sse");
    }

    #[test]
    fn force_identity_for_stream_flag_requests() {
        let headers = HeaderMap::new();

        assert!(should_force_identity_encoding(
            "/v1/responses",
            &json!({ "stream": true }),
            &headers
        ));
    }

    #[test]
    fn force_identity_for_gemini_stream_endpoints() {
        let headers = HeaderMap::new();

        assert!(should_force_identity_encoding(
            "/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse",
            &json!({ "model": "gemini-2.5-pro" }),
            &headers
        ));
    }

    #[test]
    fn streaming_request_detects_gemini_sse_without_body_stream_flag() {
        let headers = HeaderMap::new();

        assert!(is_streaming_request(
            "/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse",
            &json!({ "model": "gemini-2.5-pro" }),
            &headers
        ));
    }

    #[test]
    fn force_identity_for_sse_accept_header() {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));

        assert!(should_force_identity_encoding(
            "/v1/responses",
            &json!({ "model": "gpt-5" }),
            &headers
        ));
    }

    #[test]
    fn non_streaming_requests_allow_automatic_compression() {
        let headers = HeaderMap::new();

        assert!(!should_force_identity_encoding(
            "/v1/responses",
            &json!({ "model": "gpt-5" }),
            &headers
        ));
    }

    // ==================== Tests related to Copilot dynamic endpoint routing ====================

    fn codex_copilot_headers(forwarder: &RequestForwarder, body: &Value) -> HeaderMap {
        let mut headers =
            super::super::providers::copilot_auth::build_copilot_request_headers("test-token")
                .unwrap();
        let request_id = headers
            .iter()
            .find(|(name, _)| name.as_str() == "x-request-id")
            .unwrap()
            .1
            .clone();
        if let Some(context) = forwarder.codex_copilot_request_context(true, body) {
            context
                .apply_headers(
                    &mut headers,
                    forwarder.copilot_optimizer_config.request_classification,
                )
                .unwrap();
        }
        let headers: HeaderMap = headers.into_iter().collect();
        assert_eq!(headers["x-request-id"], request_id);
        assert_eq!(headers["x-agent-task-id"], request_id);
        headers
    }

    #[test]
    fn codex_copilot_tool_continuations_receive_agent_and_session_headers() {
        let mut forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        forwarder.session_id = "codex_12345678-1234-1234-1234-123456789abc".to_string();
        forwarder.session_client_provided = true;
        for item_type in [
            "function_call_output",
            "custom_tool_call_output",
            "tool_search_output",
        ] {
            for stream in [false, true] {
                let body = json!({
                    "input": [{"type": item_type, "call_id": "call-1", "output": "done"}],
                    "stream": stream
                });
                let headers = codex_copilot_headers(&forwarder, &body);
                assert_eq!(headers["x-initiator"], "agent", "{body}");
                assert_eq!(
                    headers["x-interaction-id"].to_str().unwrap(),
                    super::super::copilot_optimizer::deterministic_interaction_id(
                        &forwarder.session_id
                    )
                    .unwrap()
                );
                assert_eq!(headers["x-interaction-type"], "conversation-agent");
            }
        }
    }

    #[test]
    fn codex_copilot_headers_reuse_client_session_across_turns() {
        let first = json!({"input": "Read the file"});
        let continuation = json!({
            "input": [{"type": "function_call_output", "call_id": "call-1", "output": "done"}]
        });
        for source in ["session_id", "x-session-id", "metadata"] {
            let mut headers = HeaderMap::new();
            let mut body = first.clone();
            let session_id = "12345678-1234-1234-1234-123456789abc";
            if source == "metadata" {
                body["metadata"] = json!({"session_id": session_id});
            } else {
                headers.insert(source, HeaderValue::from_static(session_id));
            }
            let session = super::super::session::extract_session_id(&headers, &body, "codex");
            let mut forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
            forwarder.session_id = session.session_id;
            forwarder.session_client_provided = session.client_provided;
            let first_headers = codex_copilot_headers(&forwarder, &first);
            let next_headers = codex_copilot_headers(&forwarder, &continuation);
            assert_eq!(first_headers["x-initiator"], "user");
            assert_eq!(next_headers["x-initiator"], "agent");
            assert_eq!(
                first_headers["x-interaction-id"], next_headers["x-interaction-id"],
                "{source}"
            );
        }
    }

    #[test]
    fn codex_copilot_headers_honor_switches_and_do_not_invent_sessions() {
        let body = json!({
            "previous_response_id": "resp-not-a-session",
            "input": [{"type": "function_call_output", "call_id": "call-1", "output": "done"}]
        });
        let session = super::super::session::extract_session_id(&HeaderMap::new(), &body, "codex");
        let mut forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        forwarder.session_id = session.session_id;
        forwarder.session_client_provided = session.client_provided;
        let headers = codex_copilot_headers(&forwarder, &body);
        assert_eq!(headers["x-initiator"], "agent");
        assert!(!headers.contains_key("x-interaction-id"));

        forwarder.session_client_provided = true;
        forwarder.copilot_optimizer_config.request_classification = false;
        let headers = codex_copilot_headers(&forwarder, &body);
        assert_eq!(headers["x-initiator"], "user");
        assert!(headers.contains_key("x-interaction-id"));

        forwarder.copilot_optimizer_config.enabled = false;
        let headers = codex_copilot_headers(&forwarder, &body);
        assert_eq!(headers["x-initiator"], "user");
        assert!(!headers.contains_key("x-interaction-id"));

        forwarder.copilot_optimizer_config.enabled = true;
        assert!(forwarder
            .codex_copilot_request_context(false, &body)
            .is_none());
    }

    #[test]
    fn codex_copilot_new_user_input_is_not_a_replayed_tool_continuation() {
        let forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        let body = json!({
            "input": [
                {"type": "function_call_output", "call_id": "call-1", "output": "done"},
                {"role": "assistant", "content": "The file is updated"},
                {"role": "user", "content": "Explain a different file"}
            ]
        });
        assert_eq!(
            codex_copilot_headers(&forwarder, &body)["x-initiator"],
            "user"
        );
    }

    #[test]
    fn copilot_request_context_preserves_claude_header_overrides() {
        let mut headers =
            super::super::providers::copilot_auth::build_copilot_request_headers("test-token")
                .unwrap();
        let context = CopilotRequestContext {
            classification: super::super::copilot_optimizer::CopilotClassification {
                initiator: "agent",
                is_warmup: false,
                is_compact: false,
                is_subagent: true,
            },
            request_id: Some("12345678-1234-1234-1234-123456789abc".to_string()),
            interaction_id: Some("abcdef12-1234-1234-1234-123456789abc".to_string()),
        };
        context.apply_headers(&mut headers, true).unwrap();
        let headers: HeaderMap = headers.into_iter().collect();
        assert_eq!(headers["x-initiator"], "agent");
        assert_eq!(headers["x-interaction-type"], "conversation-subagent");
        assert_eq!(
            headers["x-request-id"],
            context.request_id.as_deref().unwrap()
        );
        assert_eq!(headers["x-agent-task-id"], headers["x-request-id"]);
        assert_eq!(
            headers["x-interaction-id"],
            context.interaction_id.as_deref().unwrap()
        );
    }

    #[test]
    fn copilot_transport_uses_responses_only_for_openai_vendor() {
        assert_eq!(
            copilot_api_format_for_vendor(Some("OpenAI")),
            "openai_responses"
        );
        assert_eq!(
            copilot_api_format_for_vendor(Some("Anthropic")),
            "openai_chat"
        );
        assert_eq!(copilot_api_format_for_vendor(None), "openai_chat");
    }

    #[test]
    fn copilot_unversioned_url_does_not_add_v1_prefix() {
        assert_eq!(
            build_copilot_unversioned_url(
                "https://api.githubcopilot.com/",
                "/chat/completions?client_version=0.149"
            ),
            "https://api.githubcopilot.com/chat/completions?client_version=0.149"
        );
        assert_eq!(
            build_copilot_unversioned_url(
                "https://api.githubcopilot.com",
                "/responses?client_version=0.149"
            ),
            "https://api.githubcopilot.com/responses?client_version=0.149"
        );
    }

    #[test]
    fn codex_copilot_lookup_errors_preserve_cause_and_allow_failover() {
        let forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        let copilot = test_provider_with_type(Some("github_copilot"));
        for (cause, expected_kind) in [
            (CopilotAuthError::DeviceFlowNotStarted, "auth"),
            (CopilotAuthError::AuthorizationPending, "auth"),
            (CopilotAuthError::AccessDenied, "auth"),
            (CopilotAuthError::ExpiredToken, "auth"),
            (CopilotAuthError::GitHubTokenInvalid, "auth"),
            (CopilotAuthError::NoCopilotSubscription, "auth"),
            (CopilotAuthError::AccountNotFound("missing".into()), "auth"),
            (
                CopilotAuthError::NetworkError("connection reset".into()),
                "upstream",
            ),
            (
                CopilotAuthError::CopilotTokenFetchFailed("models HTTP 503".into()),
                "upstream",
            ),
            (
                CopilotAuthError::ParseError("invalid models JSON".into()),
                "config",
            ),
            (
                CopilotAuthError::IoError("permission denied".into()),
                "config",
            ),
            (
                CopilotAuthError::InvalidDomain("invalid.example/path".into()),
                "config",
            ),
        ] {
            let cause_text = cause.to_string();
            let error = codex_copilot_lookup_error("gpt-5.5", cause);
            let (kind, message) = match &error {
                ProxyError::AuthError(message) => ("auth", message),
                ProxyError::ForwardFailed(message) => ("upstream", message),
                ProxyError::ConfigError(message) => ("config", message),
                _ => panic!("unexpected capability error: {error}"),
            };
            assert_eq!(kind, expected_kind, "{error}");
            assert!(message.contains(&cause_text), "{message}");
            assert!(message.contains("gpt-5.5"), "{message}");
            assert!(!message.contains("unavailable"), "{message}");
            assert_eq!(
                forwarder.categorize_proxy_error(&error, &copilot),
                ErrorCategory::Retryable
            );
        }
    }

    #[tokio::test]
    async fn codex_copilot_validates_client_model_before_runtime_lookup() {
        let forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        let copilot = test_provider_with_type(Some("github_copilot"));
        let adapter = get_adapter(&AppType::Codex).unwrap();
        for body in [
            json!({}),
            json!({"model": null}),
            json!({"model": 42}),
            json!({"model": ""}),
            json!({"model": " \t "}),
            json!({"model": "gpt-5.5"}),
        ] {
            let mut codex_upstream_format = None;
            let error = match forwarder
                .forward(
                    &AppType::Codex,
                    &http::Method::POST,
                    &copilot,
                    "/v1/responses",
                    &body,
                    &HeaderMap::new(),
                    &Extensions::new(),
                    adapter.as_ref(),
                    &mut codex_upstream_format,
                )
                .await
            {
                Err(error) => error,
                Ok(_) => panic!("expected local validation failure: {body}"),
            };
            if body["model"] == "gpt-5.5" {
                assert!(matches!(&error, ProxyError::ConfigError(message)
                    if message.contains("AppHandle") && message.contains("gpt-5.5")));
                assert_eq!(
                    forwarder.categorize_proxy_error(&error, &copilot),
                    ErrorCategory::Retryable
                );
            } else {
                assert!(matches!(&error, ProxyError::InvalidRequest(message)
                    if message.contains("model")));
                assert_eq!(
                    forwarder.categorize_proxy_error(&error, &copilot),
                    ErrorCategory::NonRetryable
                );
            }
        }
    }

    #[test]
    fn codex_copilot_unavailable_model_is_provider_scoped() {
        let forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        let copilot = test_provider_with_type(Some("github_copilot"));
        for api_format in [
            CodexCopilotApiFormat::Auto,
            CodexCopilotApiFormat::OpenaiResponses,
            CodexCopilotApiFormat::OpenaiChat,
        ] {
            let mut body = json!({"model": "gpt-6-astra"});
            let error = apply_codex_copilot_model(&mut body, None, api_format).unwrap_err();
            assert!(matches!(&error, ProxyError::ConfigError(message)
                if message.contains("gpt-6-astra") && message.contains("unavailable")));
            assert_eq!(
                forwarder.categorize_proxy_error(&error, &copilot),
                ErrorCategory::Retryable
            );
            assert_eq!(body["model"], "gpt-6-astra");
        }
    }

    #[tokio::test]
    async fn codex_copilot_capability_failure_tries_healthy_later_provider() {
        let captured = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
        let app = axum::Router::new().route(
            "/v1/responses",
            axum::routing::post({
                let captured = captured.clone();
                move |axum::Json(body): axum::Json<Value>| {
                    let captured = captured.clone();
                    async move {
                        captured.lock().await.push(body);
                        axum::Json(json!({"status": "completed", "output": []}))
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = shutdown_rx.await;
                })
                .await
                .unwrap();
        });
        let mut forwarder = test_forwarder(Duration::from_secs(5), Duration::from_secs(5));
        forwarder.max_attempts = 2;
        // Avoid persisting a provider switch outside this in-memory test.
        forwarder.current_provider_id_at_start = "healthy".to_string();
        let copilot = test_provider_with_type(Some("github_copilot"));
        let mut healthy = test_provider_with_type(None);
        healthy.id = "healthy".to_string();
        healthy.settings_config = json!({
            "base_url": format!("http://{addr}/v1"),
            "auth": {"OPENAI_API_KEY": "test-key"}
        });
        let body = json!({"model": "gpt-5.5", "input": "Hello", "stream": false});

        let result = forwarder
            .forward_with_retry(
                &AppType::Codex,
                http::Method::POST,
                "/v1/responses",
                body.clone(),
                HeaderMap::new(),
                Extensions::new(),
                vec![copilot, healthy],
            )
            .await;

        shutdown_tx.send(()).unwrap();
        server.await.unwrap();
        let result = result.unwrap_or_else(|failure| {
            panic!(
                "Copilot capability failure blocked failover: {}",
                failure.error
            )
        });
        assert_eq!(result.provider.id, "healthy");
        assert_eq!(result.response.status(), StatusCode::OK);
        assert_eq!(
            result.codex_upstream_format,
            Some(CodexUpstreamFormat::NativeResponses)
        );
        assert_eq!(*captured.lock().await, vec![body]);
        assert_eq!(forwarder.status.read().await.success_requests, 1);
    }

    #[test]
    fn codex_copilot_metadata_selects_advertised_transport_at_forwarding_seam() {
        use super::super::providers::copilot_auth::CopilotModel;
        use super::super::providers::copilot_model_map::resolve_model_with_format;
        use crate::provider::ProviderMeta;

        let forwarder = test_forwarder(Duration::ZERO, Duration::ZERO);
        let copilot = test_provider_with_type(Some("github_copilot"));
        for (metadata, endpoints, expected) in [
            (
                json!({}),
                vec!["/responses", "/chat/completions"],
                Some((CopilotProtocol::Responses, "/responses")),
            ),
            (
                json!({"apiFormat": "openai_chat"}),
                vec!["/v1/chat/completions", "/v1/responses"],
                Some((CopilotProtocol::Responses, "/v1/responses")),
            ),
            (
                json!({"apiFormat": "openai_responses"}),
                vec!["/chat/completions"],
                Some((CopilotProtocol::Chat, "/chat/completions")),
            ),
            (
                json!({"codexCopilotApiFormat": "auto"}),
                vec!["/chat/completions", "/responses"],
                Some((CopilotProtocol::Responses, "/responses")),
            ),
            (
                json!({"codexCopilotApiFormat": "auto"}),
                vec!["/v1/messages", "/v1/chat/completions"],
                Some((CopilotProtocol::Chat, "/v1/chat/completions")),
            ),
            (
                json!({"codexCopilotApiFormat": "openai_chat"}),
                vec!["/responses", "/chat/completions"],
                Some((CopilotProtocol::Chat, "/chat/completions")),
            ),
            (
                json!({"apiFormat": "openai_responses", "codexCopilotApiFormat": "openai_chat"}),
                vec!["/v1/responses", "/v1/chat/completions"],
                Some((CopilotProtocol::Chat, "/v1/chat/completions")),
            ),
            (
                json!({"codexCopilotApiFormat": "openai_responses"}),
                vec!["/chat/completions", "/responses"],
                Some((CopilotProtocol::Responses, "/responses")),
            ),
            (
                json!({"apiFormat": "openai_chat", "codexCopilotApiFormat": "openai_responses"}),
                vec!["/v1/chat/completions", "/v1/responses/"],
                Some((CopilotProtocol::Responses, "/v1/responses")),
            ),
            (
                json!({"codexCopilotApiFormat": "openai_chat"}),
                vec!["/responses"],
                None,
            ),
            (
                json!({"codexCopilotApiFormat": "openai_responses"}),
                vec!["/v1/chat/completions"],
                None,
            ),
            (
                json!({"codexCopilotApiFormat": "auto"}),
                vec!["/v1/messages"],
                None,
            ),
            (
                json!({"codexCopilotApiFormat": "openai_chat"}),
                vec!["/v1/messages"],
                None,
            ),
            (
                json!({"codexCopilotApiFormat": "openai_responses"}),
                vec![],
                None,
            ),
        ] {
            let meta: ProviderMeta = serde_json::from_value(metadata.clone()).unwrap();
            let api_format = CodexCopilotApiFormat::from_meta(Some(&meta));
            let models = [CopilotModel {
                id: "gpt-5.6".to_string(),
                name: "GPT-5.6".to_string(),
                vendor: "OpenAI".to_string(),
                model_picker_enabled: false,
                context_window: Some(400_000),
                supported_endpoints: endpoints.into_iter().map(str::to_string).collect(),
                supports_parallel_tool_calls: None,
                reasoning_effort: None,
            }];
            let mut body = json!({"model": "GPT-5.6", "input": "Hello"});
            let resolved = resolve_model_with_format("GPT-5.6", &models, api_format);
            let result = apply_codex_copilot_model(&mut body, resolved, api_format);
            if let Some((protocol, endpoint)) = expected {
                let transport = result.unwrap();
                assert_eq!(transport.protocol, protocol, "{metadata}");
                assert_eq!(transport.endpoint, endpoint, "{metadata}");
                assert_eq!(body["model"], "gpt-5.6");
                assert_eq!(body["input"], "Hello");
                let expected_compact = if protocol == CopilotProtocol::Responses {
                    "/compact"
                } else {
                    ""
                };
                assert_eq!(
                    rewrite_codex_endpoint_for_copilot(
                        "/v1/responses/compact?x=1",
                        &transport.endpoint
                    ),
                    (
                        format!("{endpoint}{expected_compact}?x=1"),
                        Some("x=1".to_string())
                    ),
                    "{metadata}"
                );
            } else {
                let error = result.unwrap_err();
                assert_eq!(
                    forwarder.categorize_proxy_error(&error, &copilot),
                    ErrorCategory::Retryable,
                    "{metadata}: {error}"
                );
                let ProxyError::ConfigError(message) = error else {
                    panic!("expected provider ConfigError for {metadata}");
                };
                assert!(message.contains("gpt-5.6"), "{message}");
                assert!(message.contains("does not advertise"), "{message}");
                if api_format != CodexCopilotApiFormat::Auto {
                    assert!(
                        message.contains(metadata["codexCopilotApiFormat"].as_str().unwrap()),
                        "{message}"
                    );
                }
                assert_eq!(body["model"], "GPT-5.6");
            }
        }
    }

    #[test]
    fn copilot_endpoint_rewrite_preserves_advertised_version_and_compact() {
        assert_eq!(
            rewrite_codex_endpoint_for_copilot("/v1/responses?x=1", "/responses"),
            ("/responses?x=1".to_string(), Some("x=1".to_string()))
        );
        assert_eq!(
            rewrite_codex_endpoint_for_copilot("/responses", "/v1/responses"),
            ("/v1/responses".to_string(), None)
        );
        assert_eq!(
            rewrite_codex_endpoint_for_copilot("/v1/responses/compact", "/responses"),
            ("/responses/compact".to_string(), None)
        );
    }

    /// Verify the is_copilot detection logic: judged by provider_type
    #[test]
    fn copilot_detection_via_provider_type() {
        let provider = test_provider_with_type(Some("github_copilot"));
        assert!(is_managed_copilot_request(
            &AppType::Codex,
            &provider,
            "https://copilot-api.corp.example.com"
        ));
    }

    /// Claude keeps the old URL recognition; Codex must have an explicit managed identity, to
    /// avoid taking over self-hosted relays.
    #[test]
    fn copilot_detection_via_base_url() {
        let ordinary = test_provider_with_type(None);
        assert!(is_managed_copilot_request(
            &AppType::Claude,
            &ordinary,
            "https://api.githubcopilot.com"
        ));
        assert!(!is_managed_copilot_request(
            &AppType::Codex,
            &ordinary,
            "https://api.githubcopilot.com"
        ));
        assert!(!is_managed_copilot_request(
            &AppType::Codex,
            &ordinary,
            "https://copilot-api.example.com"
        ));
        assert!(!is_managed_copilot_request(
            &AppType::Claude,
            &ordinary,
            "https://api.anthropic.com"
        ));
    }

    /// Verify the dynamic endpoint replacement condition
    #[test]
    fn dynamic_endpoint_replacement_conditions() {
        // Condition: is_copilot && !is_full_url
        let test_cases = [
            (true, false, true, "Copilot + 非 full_url 应该替换"),
            (true, true, false, "Copilot + full_url 不应替换"),
            (false, false, false, "非 Copilot 不应替换"),
            (false, true, false, "非 Copilot + full_url 不应替换"),
        ];

        for (is_copilot, is_full_url, should_replace, desc) in test_cases {
            let will_replace = is_copilot && !is_full_url;
            assert_eq!(will_replace, should_replace, "{desc}");
        }
    }

    // ===== P3: regression tests for the media switches at the forwarder layer =====
    // Verify the gate's "wiring" at the forwarder layer, not the media_sanitizer pure functions
    // themselves.

    fn forwarder_with_rectifier(config: RectifierConfig) -> RequestForwarder {
        let mut fwd = test_forwarder(Duration::from_secs(1), Duration::from_secs(1));
        fwd.rectifier_config = config;
        fwd
    }

    fn provider_with_settings(settings_config: Value) -> Provider {
        let mut p = test_provider_with_type(Some("anthropic"));
        p.settings_config = settings_config;
        p
    }

    fn body_with_image(model: &str) -> Value {
        json!({
            "model": model,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "abc" } }
                ]
            }]
        })
    }

    fn body_with_codex_input_image(model: &str) -> Value {
        json!({
            "model": model,
            "input": [{
                "role": "user",
                "content": [
                    { "type": "input_image", "image_url": "data:image/png;base64,abc" }
                ]
            }]
        })
    }

    fn body_with_codex_tool_output_image(stringified: bool) -> Value {
        let output = json!({
            "content": [{
                "type": "input_image",
                "image_url": "data:image/png;base64,TOOL_OUTPUT_SENTINEL"
            }]
        });
        json!({
            "model": "any-model",
            "input": [{
                "type": "function_call_output",
                "call_id": "call_1",
                "output": if stringified {
                    Value::String(output.to_string())
                } else {
                    output
                }
            }]
        })
    }

    fn body_with_stringified_chat_tool_image() -> Value {
        let content = json!({
            "content": [{
                "type": "image",
                "mimeType": "image/png",
                "data": "CHAT_TOOL_SENTINEL"
            }]
        })
        .to_string();
        json!({
            "model": "any-model",
            "messages": [{
                "role": "tool",
                "tool_call_id": "call_1",
                "content": content
            }]
        })
    }

    fn body_with_gemini_image() -> Value {
        json!({
            "contents": [{
                "role": "user",
                "parts": [{
                    "inlineData": {
                        "mimeType": "image/png",
                        "data": "GEMINI_SENTINEL"
                    }
                }]
            }]
        })
    }

    fn image_unsupported_error() -> ProxyError {
        ProxyError::UpstreamError {
            status: 400,
            body: Some(
                r#"{"error":{"message":"This model does not support image input"}}"#.to_string(),
            ),
        }
    }
    #[test]
    fn prevention_replaces_when_all_switches_on_and_model_in_heuristic_list() {
        let fwd = forwarder_with_rectifier(RectifierConfig::default());
        let provider = provider_with_settings(json!({}));
        let mut body = body_with_image("qwen3-coder-plus");

        let replaced = fwd.apply_media_prevention(&mut body, &provider);

        assert_eq!(replaced, 1, "默认全开 + 名单内模型应预替换");
        assert_eq!(body["messages"][0]["content"][0]["type"], "text");
    }

    #[test]
    fn prevention_skipped_when_media_fallback_off() {
        // request_media_fallback off: no pre-replacement even if the list matches.
        let fwd = forwarder_with_rectifier(RectifierConfig {
            request_media_fallback: false,
            ..RectifierConfig::default()
        });
        let provider = provider_with_settings(json!({}));
        let mut body = body_with_image("qwen3-coder-plus");

        let replaced = fwd.apply_media_prevention(&mut body, &provider);

        assert_eq!(replaced, 0);
        assert_eq!(body["messages"][0]["content"][0]["type"], "image");
    }

    #[test]
    fn prevention_skipped_when_master_switch_off() {
        let fwd = forwarder_with_rectifier(RectifierConfig {
            enabled: false,
            ..RectifierConfig::default()
        });
        let provider = provider_with_settings(json!({}));
        let mut body = body_with_image("qwen3-coder-plus");

        assert_eq!(fwd.apply_media_prevention(&mut body, &provider), 0);
        assert_eq!(body["messages"][0]["content"][0]["type"], "image");
    }

    #[test]
    fn prevention_heuristic_off_skips_list_but_keeps_explicit_text_only() {
        // request_media_heuristic off: the list prediction is disabled, but an explicit text-only
        // declaration still pre-replaces.
        let fwd = forwarder_with_rectifier(RectifierConfig {
            request_media_heuristic: false,
            ..RectifierConfig::default()
        });

        // (a) Model on the list, no explicit declaration → no longer pre-replaced
        let bare_provider = provider_with_settings(json!({}));
        let mut list_body = body_with_image("qwen3-coder-plus");
        assert_eq!(
            fwd.apply_media_prevention(&mut list_body, &bare_provider),
            0,
            "heuristic 关闭后名单模型不应被预替换"
        );
        assert_eq!(list_body["messages"][0]["content"][0]["type"], "image");

        // (b) Explicitly declared text-only → still pre-replaced (declaration-driven, unaffected
        // by the heuristic switch)
        let declared_provider = provider_with_settings(json!({
            "models": [ { "id": "some-text-model", "input": ["text"] } ]
        }));
        let mut declared_body = body_with_image("some-text-model");
        assert_eq!(
            fwd.apply_media_prevention(&mut declared_body, &declared_provider),
            1,
            "显式 text-only 即使关闭 heuristic 也应预替换"
        );
        assert_eq!(declared_body["messages"][0]["content"][0]["type"], "text");
    }

    #[test]
    fn reactive_triggers_when_all_switches_on() {
        let fwd = forwarder_with_rectifier(RectifierConfig::default());
        let body = body_with_image("any-model");
        assert!(fwd.media_retry_should_trigger("Claude", false, &body, &image_unsupported_error()));
    }

    #[test]
    fn reactive_triggers_for_codex_image_url_deserialize_errors() {
        let fwd = forwarder_with_rectifier(RectifierConfig::default());
        let body = body_with_codex_input_image("deepseek-v4-flash");
        let error = ProxyError::UpstreamError {
            status: 400,
            body: Some(
                r#"{"error":{"message":"Failed to deserialize the JSON body into the target type: messages[11]: unknown variant image_url, expected text"}}"#
                    .to_string(),
            ),
        };

        assert!(fwd.media_retry_should_trigger("Codex", false, &body, &error));
    }

    #[test]
    fn reactive_triggers_for_structured_and_stringified_codex_tool_images() {
        let fwd = forwarder_with_rectifier(RectifierConfig::default());

        for stringified in [false, true] {
            let body = body_with_codex_tool_output_image(stringified);
            assert!(
                fwd.media_retry_should_trigger("Codex", false, &body, &image_unsupported_error()),
                "tool-output image should trigger retry (stringified={stringified})"
            );
        }
    }

    #[test]
    fn reactive_triggers_for_chat_tool_and_gemini_images() {
        let fwd = forwarder_with_rectifier(RectifierConfig::default());

        assert!(fwd.media_retry_should_trigger(
            "Claude",
            false,
            &body_with_stringified_chat_tool_image(),
            &image_unsupported_error()
        ));
        assert!(fwd.media_retry_should_trigger(
            "Claude",
            false,
            &body_with_gemini_image(),
            &image_unsupported_error()
        ));
    }

    #[test]
    fn reactive_does_not_treat_context_limit_as_image_rejection() {
        let fwd = forwarder_with_rectifier(RectifierConfig::default());
        let body = body_with_codex_tool_output_image(false);
        let context_error = ProxyError::UpstreamError {
            status: 400,
            body: Some(r#"{"error":{"message":"maximum context length exceeded"}}"#.to_string()),
        };

        assert!(!fwd.media_retry_should_trigger("Codex", false, &body, &context_error));
    }

    #[test]
    fn reactive_skipped_when_media_fallback_off() {
        // request_media_fallback off: an upstream image error doesn't trigger the fallback retry
        // either.
        let fwd = forwarder_with_rectifier(RectifierConfig {
            request_media_fallback: false,
            ..RectifierConfig::default()
        });
        let body = body_with_image("any-model");
        assert!(!fwd.media_retry_should_trigger(
            "Claude",
            false,
            &body,
            &image_unsupported_error()
        ));
    }

    #[test]
    fn reactive_skipped_when_master_switch_off() {
        let fwd = forwarder_with_rectifier(RectifierConfig {
            enabled: false,
            ..RectifierConfig::default()
        });
        let body = body_with_image("any-model");
        assert!(!fwd.media_retry_should_trigger(
            "Claude",
            false,
            &body,
            &image_unsupported_error()
        ));
    }

    #[test]
    fn reactive_unaffected_by_heuristic_switch() {
        // Turning off request_media_heuristic doesn't affect the reactive fallback: it is
        // recovery after an observed upstream error, not a prediction.
        let fwd = forwarder_with_rectifier(RectifierConfig {
            request_media_heuristic: false,
            ..RectifierConfig::default()
        });
        let body = body_with_image("any-model");
        assert!(fwd.media_retry_should_trigger("Claude", false, &body, &image_unsupported_error()));
    }

    /// Forwarding rewrites for Codex Stack requests: identity headers, model name, hosted
    /// web_search.
    /// Start the fake upstream `app` on a free local port and return its address.
    async fn serve_upstream(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind upstream");
        let addr = listener.local_addr().expect("upstream address");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve upstream");
        });
        format!("http://{addr}")
    }

    mod codex_stack {
        use super::*;
        use tokio::sync::Mutex;

        struct Seen {
            headers: HeaderMap,
            body: Value,
        }

        struct Upstream {
            base_url: String,
            seen: Arc<Mutex<Vec<Seen>>>,
        }

        /// A fake upstream that answers 200 to everything and records the request headers and
        /// body.
        async fn upstream() -> Upstream {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let app = {
                let seen = seen.clone();
                axum::Router::new().fallback(move |headers: HeaderMap, body: Bytes| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().await.push(Seen {
                            headers,
                            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
                        });
                        (
                            StatusCode::OK,
                            [(http::header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "r1", "object": "response", "output": [] }).to_string(),
                        )
                    }
                })
            };
            Upstream {
                base_url: serve_upstream(app).await,
                seen,
            }
        }

        /// A Codex third-party provider: the model in the row is `row-model`, and the catalog only
        /// has `listed`.
        fn provider(upstream: &Upstream, api_format: &str) -> Provider {
            let mut provider = test_provider_with_type(None);
            provider.id = format!("p-{api_format}");
            provider.settings_config = json!({
                "auth": { "OPENAI_API_KEY": "sk-third-party" },
                "config": format!(
                    "model_provider = \"custom\"\nmodel = \"row-model\"\n\n[model_providers.custom]\nname = \"custom\"\nbase_url = \"{}/v1\"\nwire_api = \"responses\"\n",
                    upstream.base_url
                ),
                "modelCatalog": { "models": [{ "model": "listed" }] },
            });
            provider.meta = Some(crate::provider::ProviderMeta {
                api_format: Some(api_format.to_string()),
                ..Default::default()
            });
            provider
        }

        fn forwarder(stack: bool) -> RequestForwarder {
            let _ = rustls::crypto::ring::default_provider().install_default();
            test_forwarder(Duration::from_secs(5), Duration::from_secs(5)).stack_request(stack)
        }

        /// The ChatGPT identity Codex carries on every request when the official side is routed.
        fn chatgpt_headers() -> HeaderMap {
            let mut headers = HeaderMap::new();
            for (name, value) in [
                ("content-type", "application/json"),
                ("authorization", "Bearer chatgpt-access-token"),
                ("chatgpt-account-id", "acct-workspace"),
                ("originator", "codex_cli_rs"),
                ("session_id", "session-1"),
                ("x-codex-turn-state", "state"),
                ("openai-beta", "responses=experimental"),
                ("x-oai-attestation", "device-proof"),
                ("x-openai-fedramp", "true"),
            ] {
                headers.insert(
                    http::HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                );
            }
            headers
        }

        fn body(model: &str, tools: Value) -> Value {
            json!({
                "model": model,
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }],
                "tools": tools,
                "stream": false
            })
        }

        async fn send(
            forwarder: &RequestForwarder,
            upstream: &Upstream,
            provider: Provider,
            endpoint: &str,
            body: Value,
        ) -> Seen {
            forwarder
                .forward_with_retry(
                    &AppType::Codex,
                    http::Method::POST,
                    endpoint,
                    body,
                    chatgpt_headers(),
                    Extensions::new(),
                    vec![provider],
                )
                .await
                .map_err(|error| error.error)
                .expect("forward");
            upstream.seen.lock().await.pop().expect("upstream request")
        }

        #[tokio::test]
        async fn stacked_requests_never_carry_the_chatgpt_identity() {
            let upstream = upstream().await;
            for api_format in ["openai_responses", "openai_chat", "anthropic"] {
                let seen = send(
                    &forwarder(true),
                    &upstream,
                    provider(&upstream, api_format),
                    "/responses",
                    body("listed", json!([])),
                )
                .await;
                for (name, _) in seen.headers.iter() {
                    assert!(
                        !is_codex_client_fingerprint_header(name.as_str()),
                        "{api_format}: {name} reached a third party"
                    );
                }
                let auth = seen
                    .headers
                    .get("authorization")
                    .or_else(|| seen.headers.get("x-api-key"))
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                assert!(auth.contains("sk-third-party"), "{api_format}: {auth}");
                assert!(!auth.contains("chatgpt"), "{api_format}: {auth}");
            }

            // Control: these headers are still forwarded when a routing request goes to native
            // Responses.
            let seen = send(
                &forwarder(false),
                &upstream,
                provider(&upstream, "openai_responses"),
                "/responses",
                body("listed", json!([])),
            )
            .await;
            assert!(seen.headers.contains_key("session_id"));
        }

        /// A native Responses third party can't accept Codex's private compaction trigger: turn it
        /// into a summary turn that forbids new tool calls (the tool definitions stay, since call
        /// entries in the history still reference them), and turn the MultiClaude-wrapped
        /// compaction summary into an ordinary message; compaction ciphertext of unidentifiable
        /// origin is sent as is.
        #[tokio::test]
        async fn native_third_party_compaction_becomes_summary_turn() {
            use crate::proxy::providers::codex_compaction::{
                encode_compaction_summary, COMPACT_PROMPT, SUMMARY_PREFIX,
            };
            let upstream = upstream().await;
            let mut request = body(
                "listed",
                json!([{ "type": "function", "name": "shell", "parameters": { "type": "object" } }]),
            );
            request["input"] = json!([
                { "type": "compaction", "encrypted_content": "gAAAA-openai" },
                { "type": "compaction", "encrypted_content": encode_compaction_summary("prior work") },
                { "role": "user", "content": [{ "type": "input_text", "text": "hi" }] },
                { "type": "compaction_trigger" }
            ]);
            let seen = send(
                &forwarder(true),
                &upstream,
                provider(&upstream, "openai_responses"),
                "/responses",
                request,
            )
            .await;
            assert_eq!(
                seen.body["tools"],
                json!([{ "type": "function", "name": "shell", "parameters": { "type": "object" } }])
            );
            assert_eq!(seen.body["tool_choice"], "none");
            let input = seen.body["input"].as_array().unwrap();
            assert_eq!(
                input[0],
                json!({ "type": "compaction", "encrypted_content": "gAAAA-openai" })
            );
            assert_eq!(
                input[1]["content"][0]["text"],
                format!("{SUMMARY_PREFIX}\nprior work")
            );
            assert!(input
                .iter()
                .all(|item| item["type"] != "compaction_trigger"));
            assert_eq!(input.last().unwrap()["content"][0]["text"], COMPACT_PROMPT);

            // Compaction ciphertext issued by the same upstream itself: the request is unchanged
            // byte for byte; already compacted history must not be replaced with placeholder
            // text.
            let mut own_history = body("listed", json!([]));
            own_history["input"] = json!([
                { "type": "compaction", "id": "cmp_1", "encrypted_content": "gAAAA-issued-here" },
                { "role": "user", "content": [{ "type": "input_text", "text": "go on" }] }
            ]);
            let seen = send(
                &forwarder(false),
                &upstream,
                provider(&upstream, "openai_responses"),
                "/responses",
                own_history.clone(),
            )
            .await;
            assert_eq!(seen.body["input"], own_history["input"]);

            // Control: ordinary requests are unchanged byte for byte.
            let plain = body(
                "listed",
                json!([{ "type": "function", "name": "shell", "parameters": { "type": "object" } }]),
            );
            let seen = send(
                &forwarder(true),
                &upstream,
                provider(&upstream, "openai_responses"),
                "/responses",
                plain.clone(),
            )
            .await;
            assert_eq!(seen.body["tools"], plain["tools"]);
            assert_eq!(seen.body["input"], plain["input"]);
        }

        /// Stripping identity headers is only for Codex: Claude Code's Stack requests still carry
        /// the Anthropic SDK request headers as usual.
        #[tokio::test]
        async fn claude_stacked_requests_keep_sdk_headers() {
            let upstream = upstream().await;
            let mut provider = test_provider_with_type(None);
            provider.settings_config = json!({
                "env": {
                    "ANTHROPIC_BASE_URL": upstream.base_url,
                    "ANTHROPIC_AUTH_TOKEN": "sk-third-party",
                }
            });
            let mut headers = HeaderMap::new();
            for (name, value) in [
                ("content-type", "application/json"),
                ("x-stainless-lang", "js"),
                ("x-stainless-package-version", "0.60.0"),
            ] {
                headers.insert(
                    http::HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                );
            }
            forwarder(true)
                .forward_with_retry(
                    &AppType::Claude,
                    http::Method::POST,
                    "/v1/messages",
                    json!({
                        "model": "stacked-model",
                        "max_tokens": 16,
                        "messages": [{ "role": "user", "content": "hi" }]
                    }),
                    headers,
                    Extensions::new(),
                    vec![provider],
                )
                .await
                .map_err(|error| error.error)
                .expect("forward");
            let seen = upstream.seen.lock().await.pop().expect("upstream request");
            assert_eq!(seen.headers["x-stainless-lang"], "js");
            assert_eq!(seen.headers["x-stainless-package-version"], "0.60.0");
            assert_eq!(seen.body["model"], "stacked-model");
        }

        #[tokio::test]
        async fn stacked_requests_are_not_rewritten_to_the_rows_model() {
            let upstream = upstream().await;
            for api_format in ["openai_responses", "openai_chat", "anthropic"] {
                let seen = send(
                    &forwarder(true),
                    &upstream,
                    provider(&upstream, api_format),
                    "/responses",
                    body("not-listed", json!([])),
                )
                .await;
                assert_eq!(seen.body["model"], "not-listed", "{api_format}");
            }

            // Control: when a routing request goes through Chat conversion, a model outside the
            // catalog is replaced with the model in the row.
            let seen = send(
                &forwarder(false),
                &upstream,
                provider(&upstream, "openai_chat"),
                "/responses",
                body("not-listed", json!([])),
            )
            .await;
            assert_eq!(seen.body["model"], "row-model");
        }

        #[tokio::test]
        async fn stacked_requests_drop_hosted_web_search_only_where_it_is_rejected() {
            let upstream = upstream().await;
            let function = json!({ "type": "function", "name": "shell", "parameters": {} });
            let tools = json!([function.clone(), { "type": "web_search" }]);
            let with_choice = |model: &str| {
                let mut body = body(model, tools.clone());
                body["tool_choice"] = json!({ "type": "web_search" });
                body
            };

            // GLM's native Responses gateway doesn't accept hosted web_search: remove the tool
            // and the tool_choice pointing at it.
            for endpoint in ["/responses", "/responses/compact"] {
                let seen = send(
                    &forwarder(true),
                    &upstream,
                    provider(&upstream, "openai_responses"),
                    endpoint,
                    with_choice("glm-5.2"),
                )
                .await;
                assert_eq!(seen.body["tools"], json!([function.clone()]), "{endpoint}");
                assert!(seen.body.get("tool_choice").is_none(), "{endpoint}");
            }

            // When it is the only tool left, delete the whole `tools`.
            let seen = send(
                &forwarder(true),
                &upstream,
                provider(&upstream, "openai_responses"),
                "/responses",
                body("glm-5.2", json!([{ "type": "web_search" }])),
            )
            .await;
            assert!(seen.body.get("tools").is_none(), "{}", seen.body);

            // Control: supported upstreams and routing requests are forwarded as is.
            for (stack, model) in [(true, "deepseek-v4-pro"), (false, "glm-5.2")] {
                let seen = send(
                    &forwarder(stack),
                    &upstream,
                    provider(&upstream, "openai_responses"),
                    "/responses",
                    with_choice(model),
                )
                .await;
                assert_eq!(seen.body["tools"], tools, "stack={stack} {model}");
                assert_eq!(seen.body["tool_choice"]["type"], "web_search");
            }
        }

        /// A fake upstream that responds in turn according to a script and records the request
        /// headers and body.
        async fn scripted_upstream(script: Vec<(u16, Value)>) -> Upstream {
            let script = Arc::new(Mutex::new(std::collections::VecDeque::from(script)));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let app = {
                let seen = seen.clone();
                axum::Router::new().fallback(move |headers: HeaderMap, body: Bytes| {
                    let script = script.clone();
                    let seen = seen.clone();
                    async move {
                        seen.lock().await.push(Seen {
                            headers,
                            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
                        });
                        let (status, body) = script
                            .lock()
                            .await
                            .pop_front()
                            .expect("upstream script exhausted");
                        (
                            StatusCode::from_u16(status).expect("status"),
                            [(http::header::CONTENT_TYPE, "application/json")],
                            body.to_string(),
                        )
                    }
                })
            };
            Upstream {
                base_url: serve_upstream(app).await,
                seen,
            }
        }

        fn blob_rejection() -> (u16, Value) {
            (
                400,
                json!({ "error": {
                    "type": "invalid_request_error",
                    "code": "invalid_encrypted_content",
                    "message": "The encrypted content could not be verified."
                } }),
            )
        }

        fn response_ok() -> (u16, Value) {
            (
                200,
                json!({ "id": "r1", "object": "response", "output": [] }),
            )
        }

        /// The previous turn was with another native Responses upstream, and the history keeps the
        /// reasoning ciphertext it issued.
        fn history_with_foreign_reasoning() -> Value {
            let mut request = body("listed", json!([]));
            request["input"] = json!([
                { "role": "user", "content": [{ "type": "input_text", "text": "hi" }] },
                { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAAA-other-org" },
                { "type": "message", "id": "msg_1", "role": "assistant",
                  "content": [{ "type": "output_text", "text": "a" }] },
                { "role": "user", "content": [{ "type": "input_text", "text": "again" }] }
            ]);
            request
        }

        async fn forward_codex(
            forwarder: &RequestForwarder,
            provider: Provider,
        ) -> Result<ForwardResult, ForwardError> {
            forwarder
                .forward_with_retry(
                    &AppType::Codex,
                    http::Method::POST,
                    "/responses",
                    history_with_foreign_reasoning(),
                    chatgpt_headers(),
                    Extensions::new(),
                    vec![provider],
                )
                .await
        }

        fn carries_reasoning(seen: &Seen) -> bool {
            seen.body["input"]
                .as_array()
                .is_some_and(|input| input.iter().any(|item| item["type"] == "reasoning"))
        }

        /// The upstream states explicitly that it can't verify ciphertext issued by someone else:
        /// remove the reasoning entries and retry the same provider only once.
        #[tokio::test]
        async fn foreign_blob_rejection_is_retried_once_without_reasoning() {
            for stack in [true, false] {
                let upstream = scripted_upstream(vec![blob_rejection(), response_ok()]).await;
                let result =
                    forward_codex(&forwarder(stack), provider(&upstream, "openai_responses")).await;
                assert!(result.is_ok(), "stack={stack}");
                let seen = upstream.seen.lock().await;
                assert_eq!(seen.len(), 2, "stack={stack}");
                assert!(carries_reasoning(&seen[0]));
                assert!(!carries_reasoning(&seen[1]));
                assert_eq!(seen[1].body["input"].as_array().unwrap().len(), 3);
            }

            // The retry is still rejected: don't retry again, hand the second error back to the
            // client.
            let upstream = scripted_upstream(vec![blob_rejection(), blob_rejection()]).await;
            let error = forward_codex(&forwarder(true), provider(&upstream, "openai_responses"))
                .await
                .err()
                .expect("still rejected");
            assert!(matches!(
                error.error,
                ProxyError::UpstreamError { status: 400, .. }
            ));
            assert_eq!(upstream.seen.lock().await.len(), 2);
        }

        /// Officially compacted in Stack mode, then switched to another native Responses model:
        /// the official compaction ciphertext is sent as is, and when that gateway doesn't
        /// recognize it and its error wording isn't on the list, only the compaction entry is
        /// replaced and the same provider retried once, while this provider's own reasoning
        /// entries are sent as before.
        #[tokio::test]
        async fn unrecognized_compaction_is_replaced_after_a_native_third_party_rejects_it() {
            use crate::proxy::providers::codex_compaction::OPAQUE_COMPACTION_NOTE;
            let unsupported = (
                400,
                json!({ "error": { "message": "unsupported input item type: compaction" } }),
            );
            let upstream = scripted_upstream(vec![unsupported, response_ok()]).await;
            let mut request = history_with_foreign_reasoning();
            request["input"].as_array_mut().unwrap().insert(
                0,
                json!({ "type": "compaction", "encrypted_content": "gAAAA-openai" }),
            );
            forwarder(true)
                .forward_with_retry(
                    &AppType::Codex,
                    http::Method::POST,
                    "/responses",
                    request,
                    chatgpt_headers(),
                    Extensions::new(),
                    vec![provider(&upstream, "openai_responses")],
                )
                .await
                .map_err(|error| error.error)
                .expect("retried");

            let seen = upstream.seen.lock().await;
            assert_eq!(seen.len(), 2);
            assert_eq!(seen[0].body["input"][0]["type"], "compaction");
            let retried = seen[1].body["input"].as_array().unwrap();
            assert_eq!(retried.len(), 5);
            assert_eq!(retried[0]["content"][0]["text"], OPAQUE_COMPACTION_NOTE);
            assert!(carries_reasoning(&seen[1]));
        }

        /// The fallback for wording not on the list is only for Codex's native Responses third
        /// parties: the official compaction ciphertext is only replaced when the error names it,
        /// and Grok Build's compaction ciphertext is xAI's own.
        #[tokio::test]
        async fn generic_compaction_retry_is_limited_to_codex_third_parties() {
            let upstream = upstream().await;
            let third_party = provider(&upstream, "openai_responses");
            let mut official = third_party.clone();
            official.id = crate::database::CODEX_OFFICIAL_PROVIDER_ID.to_string();
            official.category = Some("official".to_string());
            let request = json!({ "input": [
                { "type": "compaction", "encrypted_content": "gAAAA-openai" }
            ] });
            let unsupported = ProxyError::UpstreamError {
                status: 400,
                body: Some("unsupported input item".to_string()),
            };
            let forwarder = forwarder(false);
            let gate = |app_type: AppType, provider: &Provider| {
                forwarder.opaque_state_retry_rejection(
                    &app_type,
                    provider,
                    Some(CodexUpstreamFormat::NativeResponses),
                    false,
                    &request,
                    &unsupported,
                )
            };

            assert_eq!(
                gate(AppType::Codex, &third_party),
                Some(OpaqueStateRejection {
                    reasoning: false,
                    compaction: true
                })
            );
            assert_eq!(gate(AppType::Codex, &official), None);
            assert_eq!(gate(AppType::GrokBuild, &third_party), None);
        }

        #[test]
        fn copilot_opaque_retry_uses_actual_transport_not_legacy_static_format() {
            let forwarder = forwarder(false);
            let mut provider = provider(
                &Upstream {
                    base_url: "https://api.githubcopilot.com".to_string(),
                    seen: Arc::new(tokio::sync::Mutex::new(Vec::new())),
                },
                "openai_chat",
            );
            provider.meta = Some(crate::provider::ProviderMeta {
                provider_type: Some("github_copilot".to_string()),
                api_format: Some("openai_chat".to_string()),
                ..Default::default()
            });
            let request = json!({ "input": [
                { "type": "compaction", "encrypted_content": "gAAAA-openai" }
            ] });
            let unsupported = ProxyError::UpstreamError {
                status: 400,
                body: Some("unsupported input item".to_string()),
            };

            assert_eq!(
                forwarder.opaque_state_retry_rejection(
                    &AppType::Codex,
                    &provider,
                    Some(CodexUpstreamFormat::NativeResponses),
                    false,
                    &request,
                    &unsupported,
                ),
                Some(OpaqueStateRejection {
                    reasoning: false,
                    compaction: true,
                })
            );
            assert_eq!(
                forwarder.opaque_state_retry_rejection(
                    &AppType::Codex,
                    &provider,
                    Some(CodexUpstreamFormat::ChatCompletions),
                    false,
                    &request,
                    &unsupported,
                ),
                None
            );
        }

        /// Other 400s and upstreams converted to Chat don't trigger it.
        #[tokio::test]
        async fn blob_retry_only_follows_self_identified_rejections_on_native_upstreams() {
            let unrelated = (
                400,
                json!({ "error": { "type": "invalid_request_error", "message": "Invalid value for 'model'." } }),
            );
            let upstream = scripted_upstream(vec![unrelated]).await;
            assert!(
                forward_codex(&forwarder(true), provider(&upstream, "openai_responses"))
                    .await
                    .is_err()
            );
            assert_eq!(upstream.seen.lock().await.len(), 1);

            let upstream = scripted_upstream(vec![blob_rejection()]).await;
            assert!(
                forward_codex(&forwarder(true), provider(&upstream, "openai_chat"))
                    .await
                    .is_err()
            );
            assert_eq!(upstream.seen.lock().await.len(), 1);
        }

        /// A fake upstream that responds in turn according to a script, each step setting its own
        /// content-type and raw response body (used for streaming).
        async fn raw_upstream(script: Vec<(u16, &'static str, String)>) -> Upstream {
            let script = Arc::new(Mutex::new(std::collections::VecDeque::from(script)));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let app = {
                let seen = seen.clone();
                axum::Router::new().fallback(move |headers: HeaderMap, body: Bytes| {
                    let script = script.clone();
                    let seen = seen.clone();
                    async move {
                        seen.lock().await.push(Seen {
                            headers,
                            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
                        });
                        let (status, content_type, body) = script
                            .lock()
                            .await
                            .pop_front()
                            .expect("upstream script exhausted");
                        (
                            StatusCode::from_u16(status).expect("status"),
                            [(http::header::CONTENT_TYPE, content_type)],
                            body,
                        )
                    }
                })
            };
            Upstream {
                base_url: serve_upstream(app).await,
                seen,
            }
        }

        const ENCRYPTED_TASK_REJECTION: &str =
            "Encrypted function output content could not be decrypted or decoded.";

        fn sse(events: &[Value]) -> (u16, &'static str, String) {
            let body = events
                .iter()
                .map(|event| {
                    format!(
                        "event: {}\ndata: {event}\n\n",
                        event["type"].as_str().unwrap()
                    )
                })
                .collect::<String>();
            (200, "text/event-stream", body)
        }

        fn failed_stream(message: &str) -> (u16, &'static str, String) {
            sse(&[
                json!({ "type": "response.created", "response": { "id": "r1", "status": "in_progress" } }),
                json!({ "type": "response.failed", "response": { "id": "r1", "status": "failed",
                         "error": { "code": "server_error", "message": message } } }),
            ])
        }

        fn completed_stream() -> (u16, &'static str, String) {
            sse(&[
                json!({ "type": "response.created", "response": { "id": "r1", "status": "in_progress" } }),
                json!({ "type": "response.output_item.added", "output_index": 0,
                         "item": { "type": "message", "id": "msg_1", "role": "assistant", "content": [] } }),
                json!({ "type": "response.completed", "response": { "id": "r1", "status": "completed", "output": [] } }),
            ])
        }

        /// The subagent's first request: it ends with the task ciphertext issued by the main
        /// agent's provider. `history` goes before it.
        fn sub_agent_request(history: Vec<Value>) -> Value {
            let mut input = history;
            input.push(json!({
                "type": "agent_message",
                "author": "/root",
                "recipient": "/root/worker",
                "content": [
                    { "type": "input_text", "text": "Message Type: NEW_TASK\nTask name: /root/worker\nSender: /root\nPayload:\n" },
                    { "type": "encrypted_content", "encrypted_content": "gAAAAB-task-from-main" }
                ]
            }));
            json!({ "model": "listed", "input": input, "stream": true })
        }

        async fn forward_sub_agent(
            upstream: &Upstream,
            request: Value,
        ) -> Result<ForwardResult, ForwardError> {
            forwarder(true)
                .forward_with_retry(
                    &AppType::Codex,
                    http::Method::POST,
                    "/responses",
                    request,
                    chatgpt_headers(),
                    Extensions::new(),
                    vec![provider(upstream, "openai_responses")],
                )
                .await
        }

        async fn body_text(result: ForwardResult) -> String {
            let chunks: Vec<_> = result.response.bytes_stream().collect().await;
            let bytes: Vec<u8> = chunks
                .into_iter()
                .flat_map(|chunk| chunk.expect("chunk").to_vec())
                .collect();
            String::from_utf8(bytes).expect("utf8")
        }

        fn is_unreadable_task_error(error: &ProxyError) -> bool {
            let ProxyError::UpstreamError {
                status: 400,
                body: Some(body),
            } = error
            else {
                return false;
            };
            serde_json::from_str::<Value>(body)
                .is_ok_and(|body| body["error"]["code"] == "unreadable_encrypted_agent_task")
        }

        fn task_ciphertext(seen: &Seen) -> &Value {
            &seen.body["input"].as_array().unwrap().last().unwrap()["content"][1]
                ["encrypted_content"]
        }

        /// The subagent switched providers: the upstream says in the stream, before output, that
        /// it can't decrypt. Don't hand an empty task to the subagent and don't let Codex retry
        /// against the same error; explain the reason directly.
        #[tokio::test]
        async fn sub_agent_task_rejected_in_stream_returns_an_explanation() {
            let upstream = raw_upstream(vec![failed_stream(ENCRYPTED_TASK_REJECTION)]).await;
            let error = forward_sub_agent(&upstream, sub_agent_request(Vec::new()))
                .await
                .err()
                .expect("rejected");
            assert!(is_unreadable_task_error(&error.error), "{:?}", error.error);
            // There is no historical state from other providers in the request to remove: send
            // only once.
            assert_eq!(upstream.seen.lock().await.len(), 1);
        }

        /// When the history also has other providers' state, first remove that from the history
        /// and retry once with the task kept as is; explain the reason only if still rejected.
        #[tokio::test]
        async fn sub_agent_retry_strips_history_but_keeps_the_task() {
            let history = vec![
                json!({ "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAAA-other-org" }),
                json!({ "type": "agent_message", "author": "/root", "recipient": "/root/worker",
                         "content": [{ "type": "encrypted_content", "encrypted_content": "gAAAA-older-task" }] }),
            ];
            let upstream = raw_upstream(vec![
                failed_stream(ENCRYPTED_TASK_REJECTION),
                failed_stream(ENCRYPTED_TASK_REJECTION),
            ])
            .await;
            let error = forward_sub_agent(&upstream, sub_agent_request(history.clone()))
                .await
                .err()
                .expect("rejected");
            assert!(is_unreadable_task_error(&error.error), "{:?}", error.error);
            let seen = upstream.seen.lock().await;
            assert_eq!(seen.len(), 2);
            assert!(carries_reasoning(&seen[0]));
            assert!(!carries_reasoning(&seen[1]));
            assert_eq!(seen[1].body["input"][0]["content"][0]["type"], "input_text");
            assert_eq!(task_ciphertext(&seen[1]), "gAAAAB-task-from-main");
            drop(seen);

            // The state in the history is the real problem: the retry succeeds and the task still
            // reaches the upstream as is.
            let upstream = raw_upstream(vec![
                failed_stream(ENCRYPTED_TASK_REJECTION),
                completed_stream(),
            ])
            .await;
            assert!(forward_sub_agent(&upstream, sub_agent_request(history))
                .await
                .is_ok());
            let seen = upstream.seen.lock().await;
            assert_eq!(seen.len(), 2);
            assert_eq!(task_ciphertext(&seen[1]), "gAAAAB-task-from-main");
        }

        /// HTTP errors are handled the same way.
        #[tokio::test]
        async fn sub_agent_task_rejected_over_http_returns_an_explanation() {
            let rejection = json!({ "error": { "message": ENCRYPTED_TASK_REJECTION } }).to_string();
            let upstream = raw_upstream(vec![(502, "application/json", rejection)]).await;
            let error = forward_sub_agent(&upstream, sub_agent_request(Vec::new()))
                .await
                .err()
                .expect("rejected");
            assert!(is_unreadable_task_error(&error.error), "{:?}", error.error);
            assert_eq!(upstream.seen.lock().await.len(), 1);
        }

        /// The buffering stage has a single deadline: even if the upstream keeps sending
        /// heartbeats before output, the stream can't be held back from the client indefinitely.
        #[tokio::test]
        async fn sub_agent_hold_has_one_deadline_despite_heartbeats() {
            const HEARTBEATS: u32 = 40;
            let created = "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n";
            let completed = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"status\":\"completed\",\"output\":[]}}\n\n";
            let app = axum::Router::new().fallback(move || async move {
                let stream = futures::stream::unfold(0u32, move |n| async move {
                    if n > HEARTBEATS {
                        return None;
                    }
                    if n > 0 {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    let chunk = match n {
                        0 => created,
                        HEARTBEATS => completed,
                        _ => ": keepalive\n\n",
                    };
                    Some((
                        Ok::<_, std::io::Error>(Bytes::from_static(chunk.as_bytes())),
                        n + 1,
                    ))
                });
                (
                    [(http::header::CONTENT_TYPE, "text/event-stream")],
                    axum::body::Body::from_stream(stream),
                )
            });
            let upstream = Upstream {
                base_url: serve_upstream(app).await,
                seen: Arc::new(Mutex::new(Vec::new())),
            };
            let _ = rustls::crypto::ring::default_provider().install_default();
            let forwarder = test_forwarder(Duration::from_secs(5), Duration::from_millis(100))
                .stack_request(true);

            let started = std::time::Instant::now();
            let result = forwarder
                .forward_with_retry(
                    &AppType::Codex,
                    http::Method::POST,
                    "/responses",
                    sub_agent_request(Vec::new()),
                    chatgpt_headers(),
                    Extensions::new(),
                    vec![provider(&upstream, "openai_responses")],
                )
                .await
                .map_err(|error| error.error)
                .expect("committed");
            let handed_over = started.elapsed();
            // Heartbeats run for 800ms; the deadline is 100ms, so handing over the stream
            // shouldn't wait for the heartbeats to finish.
            assert!(
                handed_over < Duration::from_millis(500),
                "held for {handed_over:?}"
            );
            let text = body_text(result).await;
            assert!(text.starts_with(created), "{text}");
            assert!(text.ends_with(completed), "{text}");
            assert_eq!(
                text.matches(": keepalive").count(),
                (HEARTBEATS - 1) as usize
            );
        }

        /// The upstream can decrypt (same provider) or it is a different failure: the stream the
        /// client receives is byte-for-byte what the upstream sent.
        #[tokio::test]
        async fn sub_agent_streams_pass_through_unchanged_otherwise() {
            for step in [completed_stream(), failed_stream("backend exploded")] {
                let expected = step.2.clone();
                let upstream = raw_upstream(vec![step]).await;
                let result = forward_sub_agent(&upstream, sub_agent_request(Vec::new()))
                    .await
                    .map_err(|error| error.error)
                    .expect("committed");
                assert_eq!(body_text(result).await, expected);
                assert_eq!(upstream.seen.lock().await.len(), 1);
            }
        }
    }

    /// The bookkeeping left after a request ends: proxy statistics, "in use", circuit breaker.
    /// Each exit path is asserted once, locking down the effect of the three wrap-ups (success,
    /// failure, not counted by the breaker) on routing state.
    mod bookkeeping {
        use super::*;
        use std::collections::VecDeque;
        use tokio::sync::Mutex;

        struct Upstream {
            base_url: String,
            requests: Arc<Mutex<Vec<Value>>>,
        }

        /// A fake upstream that returns responses in turn according to a script and records the
        /// request bodies received.
        async fn upstream(script: Vec<(u16, Value)>) -> Upstream {
            let script = Arc::new(Mutex::new(VecDeque::from(script)));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let app = {
                let requests = requests.clone();
                axum::Router::new().fallback(move |body: Bytes| {
                    let script = script.clone();
                    let requests = requests.clone();
                    async move {
                        requests
                            .lock()
                            .await
                            .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                        let (status, body) = script
                            .lock()
                            .await
                            .pop_front()
                            .expect("upstream script exhausted");
                        (
                            StatusCode::from_u16(status).expect("status"),
                            [(http::header::CONTENT_TYPE, "application/json")],
                            body.to_string(),
                        )
                    }
                })
            };
            Upstream {
                base_url: serve_upstream(app).await,
                requests,
            }
        }

        fn provider(id: &str, upstream: &Upstream) -> Provider {
            let mut provider = test_provider_with_type(None);
            provider.id = id.to_string();
            provider.name = format!("Provider {id}");
            provider.settings_config = json!({
                "env": {
                    "ANTHROPIC_BASE_URL": upstream.base_url,
                    "ANTHROPIC_AUTH_TOKEN": "sk-test",
                }
            });
            provider
        }

        fn forwarder(max_attempts: usize, provider_at_start: &str) -> RequestForwarder {
            // Really sending requests requires an HTTP client; the rustls backend installed at
            // app startup is not there in tests (same as lib.rs).
            let _ = rustls::crypto::ring::default_provider().install_default();
            let mut forwarder = test_forwarder(Duration::from_secs(5), Duration::from_secs(5));
            forwarder.max_attempts = max_attempts;
            forwarder.current_provider_id_at_start = provider_at_start.to_string();
            forwarder
        }

        async fn send(
            forwarder: &RequestForwarder,
            providers: Vec<Provider>,
            body: Value,
        ) -> Result<ForwardResult, ForwardError> {
            let mut headers = HeaderMap::new();
            headers.insert(
                http::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            forwarder
                .forward_with_retry(
                    &AppType::Claude,
                    http::Method::POST,
                    "/v1/messages",
                    body,
                    headers,
                    Extensions::new(),
                    providers,
                )
                .await
        }

        fn ok() -> (u16, Value) {
            (
                200,
                json!({
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "model": "claude-sonnet-4-5",
                    "content": [{ "type": "text", "text": "ok" }],
                    "stop_reason": "end_turn",
                    "usage": { "input_tokens": 1, "output_tokens": 1 }
                }),
            )
        }

        fn error(status: u16, message: &str) -> (u16, Value) {
            (
                status,
                json!({
                    "type": "error",
                    "error": { "type": "invalid_request_error", "message": message }
                }),
            )
        }

        const SIGNATURE_ERROR: &str =
            "messages.1.content.0: Invalid `signature` in `thinking` block";
        const BUDGET_ERROR: &str =
            "thinking.budget_tokens: Input should be greater than or equal to 1024";

        fn plain_body() -> Value {
            json!({
                "model": "claude-sonnet-4-5",
                "max_tokens": 1000,
                "messages": [{ "role": "user", "content": "hi" }]
            })
        }

        fn body_with_thinking_signature() -> Value {
            json!({
                "model": "claude-sonnet-4-5",
                "max_tokens": 1000,
                "messages": [
                    { "role": "user", "content": "hi" },
                    { "role": "assistant", "content": [
                        { "type": "thinking", "thinking": "t", "signature": "sig" },
                        { "type": "text", "text": "a" }
                    ]},
                    { "role": "user", "content": "again" }
                ]
            })
        }

        fn body_with_thinking(thinking: Value) -> Value {
            let mut body = plain_body();
            body["thinking"] = thinking;
            body
        }

        #[derive(Debug, PartialEq)]
        struct Books {
            total: u64,
            success: u64,
            failed: u64,
            success_rate: f32,
            failover_count: u64,
            last_error: Option<String>,
            /// Which provider was tried last (`ProxyStatus.current_provider_id`).
            attempting: Option<String>,
            /// "In use" (`current_providers`), written only on success.
            in_use: Option<String>,
        }

        async fn books(forwarder: &RequestForwarder) -> Books {
            let status = forwarder.status.read().await;
            Books {
                total: status.total_requests,
                success: status.success_requests,
                failed: status.failed_requests,
                success_rate: status.success_rate,
                failover_count: status.failover_count,
                last_error: status.last_error.clone(),
                attempting: status.current_provider_id.clone(),
                in_use: forwarder
                    .current_providers
                    .read()
                    .await
                    .get("claude")
                    .map(|(id, _)| id.clone()),
            }
        }

        /// (total, failures) recorded by the circuit breaker; `None` when no breaker was ever
        /// created. Success is recorded asynchronously, so wait for it to land.
        async fn breaker(forwarder: &RequestForwarder, provider_id: &str) -> Option<(u32, u32)> {
            for _ in 0..200 {
                if let Some(stats) = forwarder
                    .router
                    .get_circuit_breaker_stats(provider_id, "claude")
                    .await
                {
                    if stats.total_requests > 0 {
                        return Some((stats.total_requests, stats.failed_requests));
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            forwarder
                .router
                .get_circuit_breaker_stats(provider_id, "claude")
                .await
                .map(|stats| (stats.total_requests, stats.failed_requests))
        }

        fn expect_err(result: Result<ForwardResult, ForwardError>) -> ForwardError {
            match result {
                Ok(_) => panic!("expected the request to fail"),
                Err(err) => err,
            }
        }

        #[tokio::test]
        async fn success_on_the_first_provider() {
            let up = upstream(vec![ok()]).await;
            let fwd = forwarder(1, "p1");

            let result = send(&fwd, vec![provider("p1", &up)], plain_body()).await;

            assert_eq!(result.ok().map(|r| r.provider.id), Some("p1".into()));
            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 1,
                    failed: 0,
                    success_rate: 100.0,
                    failover_count: 0,
                    last_error: None,
                    attempting: Some("p1".into()),
                    in_use: Some("p1".into()),
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, Some((1, 0)));
        }

        #[tokio::test]
        async fn failover_to_the_second_provider_counts_a_switch() {
            let up1 = upstream(vec![error(500, "boom")]).await;
            let up2 = upstream(vec![ok()]).await;
            let fwd = forwarder(2, "p1");

            let result = send(
                &fwd,
                vec![provider("p1", &up1), provider("p2", &up2)],
                plain_body(),
            )
            .await;

            assert_eq!(result.ok().map(|r| r.provider.id), Some("p2".into()));
            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 1,
                    failed: 0,
                    success_rate: 100.0,
                    failover_count: 1,
                    last_error: None,
                    attempting: Some("p2".into()),
                    in_use: Some("p2".into()),
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, Some((1, 1)));
            assert_eq!(breaker(&fwd, "p2").await, Some((1, 0)));
        }

        #[tokio::test]
        async fn non_retryable_error_is_neutral_for_the_breaker() {
            let up = upstream(vec![error(400, "bad request")]).await;
            let fwd = forwarder(1, "p1");

            let err = expect_err(send(&fwd, vec![provider("p1", &up)], plain_body()).await);

            assert_eq!(err.provider.map(|p| p.id), Some("p1".into()));
            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 0,
                    failed: 1,
                    success_rate: 0.0,
                    failover_count: 0,
                    last_error: Some(err.error.to_string()),
                    attempting: Some("p1".into()),
                    in_use: None,
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, None);
        }

        #[tokio::test]
        async fn every_provider_failing_records_each_failure() {
            let up1 = upstream(vec![error(500, "boom")]).await;
            let up2 = upstream(vec![error(503, "busy")]).await;
            let fwd = forwarder(2, "p1");

            let err = expect_err(
                send(
                    &fwd,
                    vec![provider("p1", &up1), provider("p2", &up2)],
                    plain_body(),
                )
                .await,
            );

            assert_eq!(err.provider.map(|p| p.id), Some("p2".into()));
            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 0,
                    failed: 1,
                    success_rate: 0.0,
                    failover_count: 0,
                    last_error: Some("所有供应商都失败".into()),
                    attempting: Some("p2".into()),
                    in_use: None,
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, Some((1, 1)));
            assert_eq!(breaker(&fwd, "p2").await, Some((1, 1)));
        }

        #[tokio::test]
        async fn open_breakers_reject_every_provider_without_sending() {
            let up1 = upstream(vec![]).await;
            let up2 = upstream(vec![]).await;
            let fwd = forwarder(2, "p1");
            for id in ["p1", "p2"] {
                for _ in 0..20 {
                    let _ = fwd
                        .router
                        .record_result(id, "claude", false, false, Some("seed".into()))
                        .await;
                }
            }

            let err = expect_err(
                send(
                    &fwd,
                    vec![provider("p1", &up1), provider("p2", &up2)],
                    plain_body(),
                )
                .await,
            );

            assert!(matches!(err.error, ProxyError::NoAvailableProvider));
            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 0,
                    failed: 1,
                    success_rate: 0.0,
                    failover_count: 0,
                    last_error: Some("所有供应商暂时不可用（熔断器限制）".into()),
                    attempting: None,
                    in_use: None,
                }
            );
            assert!(up1.requests.lock().await.is_empty());
            assert!(up2.requests.lock().await.is_empty());
        }

        #[tokio::test]
        async fn signature_rectifier_retry_success() {
            let up = upstream(vec![error(400, SIGNATURE_ERROR), ok()]).await;
            let fwd = forwarder(1, "p1");

            let result = send(
                &fwd,
                vec![provider("p1", &up)],
                body_with_thinking_signature(),
            )
            .await;

            assert!(result.is_ok());
            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 1,
                    failed: 0,
                    success_rate: 100.0,
                    failover_count: 0,
                    last_error: None,
                    attempting: Some("p1".into()),
                    in_use: Some("p1".into()),
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, Some((1, 0)));
            let requests = up.requests.lock().await;
            assert_eq!(requests.len(), 2);
            assert!(!requests[1].to_string().contains("\"signature\""));
        }

        #[tokio::test]
        async fn signature_rectifier_retry_client_error_is_neutral() {
            let up = upstream(vec![error(400, SIGNATURE_ERROR), error(400, "still bad")]).await;
            let fwd = forwarder(1, "p1");

            let err = expect_err(
                send(
                    &fwd,
                    vec![provider("p1", &up)],
                    body_with_thinking_signature(),
                )
                .await,
            );

            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 0,
                    failed: 1,
                    success_rate: 0.0,
                    failover_count: 0,
                    last_error: Some(err.error.to_string()),
                    attempting: Some("p1".into()),
                    in_use: None,
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, None);
            assert_eq!(up.requests.lock().await.len(), 2);
        }

        #[tokio::test]
        async fn signature_rectifier_retry_provider_error_counts_against_the_breaker() {
            let up = upstream(vec![error(400, SIGNATURE_ERROR), error(502, "gateway")]).await;
            let fwd = forwarder(1, "p1");

            let err = expect_err(
                send(
                    &fwd,
                    vec![provider("p1", &up)],
                    body_with_thinking_signature(),
                )
                .await,
            );

            assert_eq!(err.provider.map(|p| p.id), Some("p1".into()));
            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 0,
                    failed: 1,
                    success_rate: 0.0,
                    failover_count: 0,
                    last_error: Some("所有供应商都失败".into()),
                    attempting: Some("p1".into()),
                    in_use: None,
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, Some((1, 1)));
            assert_eq!(up.requests.lock().await.len(), 2);
        }

        #[tokio::test]
        async fn signature_error_without_anything_to_rectify_is_neutral() {
            let up = upstream(vec![error(400, SIGNATURE_ERROR)]).await;
            let fwd = forwarder(1, "p1");

            let err = expect_err(send(&fwd, vec![provider("p1", &up)], plain_body()).await);

            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 0,
                    failed: 1,
                    success_rate: 0.0,
                    failover_count: 0,
                    last_error: Some(err.error.to_string()),
                    attempting: Some("p1".into()),
                    in_use: None,
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, None);
            assert_eq!(up.requests.lock().await.len(), 1);
        }

        #[tokio::test]
        async fn budget_rectifier_retry_success() {
            let up = upstream(vec![error(400, BUDGET_ERROR), ok()]).await;
            let fwd = forwarder(1, "p1");

            let result = send(
                &fwd,
                vec![provider("p1", &up)],
                body_with_thinking(json!({ "type": "enabled", "budget_tokens": 500 })),
            )
            .await;

            assert!(result.is_ok());
            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 1,
                    failed: 0,
                    success_rate: 100.0,
                    failover_count: 0,
                    last_error: None,
                    attempting: Some("p1".into()),
                    in_use: Some("p1".into()),
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, Some((1, 0)));
            let requests = up.requests.lock().await;
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1]["thinking"]["budget_tokens"], 32000);
        }

        #[tokio::test]
        async fn budget_error_without_anything_to_rectify_is_neutral() {
            let up = upstream(vec![error(400, BUDGET_ERROR)]).await;
            let fwd = forwarder(1, "p1");

            let err = expect_err(
                send(
                    &fwd,
                    vec![provider("p1", &up)],
                    body_with_thinking(json!({ "type": "adaptive" })),
                )
                .await,
            );

            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 0,
                    failed: 1,
                    success_rate: 0.0,
                    failover_count: 0,
                    last_error: Some(err.error.to_string()),
                    attempting: Some("p1".into()),
                    in_use: None,
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, None);
            assert_eq!(up.requests.lock().await.len(), 1);
        }

        #[tokio::test]
        async fn media_retry_success_on_the_second_provider_counts_a_switch() {
            let up1 = upstream(vec![error(500, "boom")]).await;
            let up2 = upstream(vec![error(400, "Model only supports text input"), ok()]).await;
            let fwd = forwarder(2, "p1");

            let result = send(
                &fwd,
                vec![provider("p1", &up1), provider("p2", &up2)],
                body_with_image("claude-sonnet-4-5"),
            )
            .await;

            assert_eq!(result.ok().map(|r| r.provider.id), Some("p2".into()));
            assert_eq!(
                books(&fwd).await,
                Books {
                    total: 1,
                    success: 1,
                    failed: 0,
                    success_rate: 100.0,
                    failover_count: 1,
                    last_error: None,
                    attempting: Some("p2".into()),
                    in_use: Some("p2".into()),
                }
            );
            assert_eq!(breaker(&fwd, "p1").await, Some((1, 1)));
            assert_eq!(breaker(&fwd, "p2").await, Some((1, 0)));
            let requests = up2.requests.lock().await;
            assert_eq!(requests.len(), 2);
            assert!(requests[1]
                .to_string()
                .contains(crate::proxy::media_sanitizer::UNSUPPORTED_IMAGE_MARKER));
        }

        // ---- Stack models: neither read nor write any routing state ----

        fn untouched() -> Books {
            Books {
                total: 0,
                success: 0,
                failed: 0,
                success_rate: 0.0,
                failover_count: 0,
                last_error: None,
                attempting: None,
                in_use: None,
            }
        }

        /// The circuit breaker never created a record for this provider (success is recorded
        /// asynchronously, give it time to land).
        async fn breaker_untouched(forwarder: &RequestForwarder, provider_id: &str) -> bool {
            tokio::time::sleep(Duration::from_millis(50)).await;
            forwarder
                .router
                .get_circuit_breaker_stats(provider_id, "claude")
                .await
                .is_none()
        }

        fn stack_forwarder() -> RequestForwarder {
            // The "current provider" at the start of the request is another one: a normal request
            // would count one failover and switch the route after success.
            forwarder(4, "route").stack_request(true)
        }

        #[tokio::test]
        async fn stacked_requests_leave_every_routing_state_alone() {
            for script in [
                vec![ok()],
                vec![error(503, "overloaded")],
                vec![error(400, "bad request")],
            ] {
                let status = script[0].0;
                let up = upstream(script).await;
                let fwd = stack_forwarder();

                let result = send(&fwd, vec![provider("kimi", &up)], plain_body()).await;

                assert_eq!(result.is_ok(), status == 200, "{status}");
                if let Ok(result) = &result {
                    assert!(result.connection_guard.is_none(), "no active connection");
                }
                assert_eq!(books(&fwd).await, untouched(), "{status}");
                assert_eq!(fwd.status.read().await.active_connections, 0);
                assert!(breaker_untouched(&fwd, "kimi").await, "{status}");
                assert_eq!(up.requests.lock().await.len(), 1, "{status}");
            }
        }

        #[tokio::test]
        async fn stacked_requests_keep_their_model() {
            let up = upstream(vec![ok(), ok()]).await;
            let mut kimi = provider("kimi", &up);
            kimi.settings_config["env"]["ANTHROPIC_MODEL"] = json!("kimi-k2");
            let mut body = plain_body();
            body["model"] = json!("kimi-k3");

            // Control: a normal request is mapped by role to the model configured in the row.
            send(&forwarder(1, "kimi"), vec![kimi.clone()], body.clone())
                .await
                .map_err(|e| e.error)
                .expect("routed");
            send(&stack_forwarder(), vec![kimi], body)
                .await
                .map_err(|e| e.error)
                .expect("stack mode");

            let requests = up.requests.lock().await;
            assert_eq!(requests[0]["model"], "kimi-k2");
            assert_eq!(requests[1]["model"], "kimi-k3");
        }

        #[tokio::test]
        async fn stacked_requests_stay_stacked_through_rectifier_retries() {
            let up = upstream(vec![error(400, SIGNATURE_ERROR), ok()]).await;
            let mut kimi = provider("kimi", &up);
            kimi.settings_config["env"]["ANTHROPIC_MODEL"] = json!("kimi-k2");
            let mut body = body_with_thinking_signature();
            body["model"] = json!("kimi-k3");
            let fwd = stack_forwarder();

            send(&fwd, vec![kimi], body)
                .await
                .map_err(|e| e.error)
                .expect("retried");

            let requests = up.requests.lock().await;
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1]["model"], "kimi-k3");
            assert!(!requests[1].to_string().contains("\"signature\""));
            assert_eq!(books(&fwd).await, untouched());
            assert!(breaker_untouched(&fwd, "kimi").await);
        }
    }
}
