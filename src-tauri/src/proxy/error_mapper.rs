//! Mapping from error type to HTTP status code
//!
//! Maps ProxyError to an appropriate HTTP status code, for logging and manually building error
//! responses

use super::ProxyError;

/// Maps ProxyError to an HTTP status code
///
/// Mapping rules:
/// - Upstream error: use the status code returned by the upstream directly
/// - Timeout: 504 Gateway Timeout
/// - Connection failure: 502 Bad Gateway
/// - No available Provider: 503 Service Unavailable
/// - Retries exhausted: 503 Service Unavailable
/// - Auth error: 401 Unauthorized
/// - Config/request error: 400 Bad Request
/// - Transform error: 422 Unprocessable Entity
/// - Other errors: 500 Internal Server Error
pub fn map_proxy_error_to_status(error: &ProxyError) -> u16 {
    match error {
        // Service state error: consistent with IntoResponse
        ProxyError::AlreadyRunning => 409,
        ProxyError::NotRunning => 503,

        // Upstream error: use the actual status code
        ProxyError::UpstreamError { status, .. } => *status,

        // Timeout error: 504 Gateway Timeout
        ProxyError::Timeout(_) | ProxyError::StreamIdleTimeout(_) => 504,

        // Forwarding failure/connection failure: 502 Bad Gateway
        ProxyError::ForwardFailed(_) => 502,

        // No available Provider: 503 Service Unavailable
        ProxyError::NoAvailableProvider => 503,

        // All providers have tripped their breakers: 503 Service Unavailable
        ProxyError::AllProvidersCircuitOpen => 503,

        // No provider configured: 503 Service Unavailable
        ProxyError::NoProvidersConfigured => 503,

        // Retries exhausted: 503 Service Unavailable
        ProxyError::MaxRetriesExceeded => 503,

        // Provider unhealthy: 503 Service Unavailable
        ProxyError::ProviderUnhealthy(_) => 503,

        // Config error/invalid request: 400 Bad Request
        ProxyError::ConfigError(_) | ProxyError::InvalidRequest(_) => 400,

        // Auth error: 401 Unauthorized
        ProxyError::AuthError(_) => 401,

        // Database error: 500 Internal Server Error
        ProxyError::DatabaseError(_) => 500,

        // Transform error: 422 Unprocessable Entity
        ProxyError::TransformError(_) => 422,

        // Other unknown errors: 500 Internal Server Error
        _ => 500,
    }
}

/// Convert ProxyError into a user-friendly error message
pub fn get_error_message(error: &ProxyError) -> String {
    match error {
        ProxyError::UpstreamError { status, body } => {
            // When the upstream gives no content, say so explicitly, otherwise the user will
            // think MultiClaude swallowed the error content (#6895)
            let body = body
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("上游未返回错误内容");
            format!("上游错误 ({status}): {body}")
        }
        ProxyError::Timeout(msg) => format!("请求超时: {msg}"),
        ProxyError::ForwardFailed(msg) => format!("转发失败: {msg}"),
        ProxyError::NoAvailableProvider => "无可用 Provider".to_string(),
        ProxyError::AllProvidersCircuitOpen => "所有供应商已熔断，无可用渠道".to_string(),
        ProxyError::NoProvidersConfigured => "未配置供应商".to_string(),
        ProxyError::MaxRetriesExceeded => "所有 Provider 都失败，重试耗尽".to_string(),
        ProxyError::ProviderUnhealthy(msg) => format!("Provider 不健康: {msg}"),
        ProxyError::DatabaseError(msg) => format!("数据库错误: {msg}"),
        ProxyError::TransformError(msg) => format!("请求/响应转换错误: {msg}"),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_map_upstream_error() {
        let error = ProxyError::UpstreamError {
            status: 401,
            body: Some("Unauthorized".to_string()),
        };
        assert_eq!(map_proxy_error_to_status(&error), 401);
    }

    #[test]
    fn test_map_timeout_error() {
        let error = ProxyError::Timeout("Request timeout".to_string());
        assert_eq!(map_proxy_error_to_status(&error), 504);
    }

    #[test]
    fn test_map_connection_error() {
        let error = ProxyError::ForwardFailed("Connection refused".to_string());
        assert_eq!(map_proxy_error_to_status(&error), 502);
    }

    #[test]
    fn test_map_no_provider_error() {
        let error = ProxyError::NoAvailableProvider;
        assert_eq!(map_proxy_error_to_status(&error), 503);
    }

    #[test]
    fn test_map_status_matches_proxy_error_response_semantics() {
        assert_eq!(
            map_proxy_error_to_status(&ProxyError::AuthError("bad token".to_string())),
            401
        );
        assert_eq!(
            map_proxy_error_to_status(&ProxyError::ConfigError("bad config".to_string())),
            400
        );
        assert_eq!(
            map_proxy_error_to_status(&ProxyError::InvalidRequest("bad request".to_string())),
            400
        );
        assert_eq!(
            map_proxy_error_to_status(&ProxyError::TransformError("bad transform".to_string())),
            422
        );
        assert_eq!(
            map_proxy_error_to_status(&ProxyError::StreamIdleTimeout(30)),
            504
        );
    }

    #[test]
    fn test_get_error_message() {
        let error = ProxyError::UpstreamError {
            status: 500,
            body: Some("Internal Server Error".to_string()),
        };
        let msg = get_error_message(&error);
        assert!(msg.contains("上游错误"));
        assert!(msg.contains("500"));
        assert!(msg.contains("Internal Server Error"));
    }

    #[test]
    fn test_get_error_message_empty_body() {
        let error_empty = ProxyError::UpstreamError {
            status: 502,
            body: Some("   ".to_string()),
        };
        assert_eq!(
            get_error_message(&error_empty),
            "上游错误 (502): 上游未返回错误内容"
        );

        let error_none = ProxyError::UpstreamError {
            status: 502,
            body: None,
        };
        assert_eq!(
            get_error_message(&error_none),
            "上游错误 (502): 上游未返回错误内容"
        );
    }
}
