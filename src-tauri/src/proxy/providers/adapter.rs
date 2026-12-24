//! Provider Adapter Trait
//!
//! Defines a unified interface for provider adapters, abstracting the handling logic of different
//! upstream providers.

use super::auth::AuthInfo;
use crate::provider::Provider;
use crate::proxy::error::ProxyError;
use serde_json::Value;

/// Provider adapter trait
///
/// All provider adapters need to implement this trait, providing a unified interface to handle:
/// - URL building
/// - Extracting auth info and injecting headers
/// - Request/response format conversion (optional)
pub trait ProviderAdapter: Send + Sync {
    /// Adapter name (for logs and debugging)
    fn name(&self) -> &'static str;

    /// Extract base_url from the Provider config
    fn extract_base_url(&self, provider: &Provider) -> Result<String, ProxyError>;

    /// Extract auth info from the Provider config
    fn extract_auth(&self, provider: &Provider) -> Option<AuthInfo>;

    /// Build the request URL
    fn build_url(&self, base_url: &str, endpoint: &str) -> String;

    /// Return auth headers as `(name, value)` pairs.
    ///
    /// The forwarder inserts these at the position of the original auth header
    /// so that header order is preserved.
    ///
    /// Returns `ProxyError::AuthError` when the credential contains characters
    /// that cannot be encoded as an HTTP header value (e.g. control chars,
    /// CR/LF), which would otherwise panic inside `HeaderValue::from_str`.
    fn get_auth_headers(
        &self,
        auth: &AuthInfo,
    ) -> Result<Vec<(http::HeaderName, http::HeaderValue)>, ProxyError>;

    /// Whether format conversion is needed
    fn needs_transform(&self, _provider: &Provider) -> bool {
        false
    }

    /// Convert the request body
    fn transform_request(&self, body: Value, _provider: &Provider) -> Result<Value, ProxyError> {
        Ok(body)
    }

    /// Convert the response body
    #[allow(dead_code)]
    fn transform_response(&self, body: Value) -> Result<Value, ProxyError> {
        Ok(body)
    }
}

/// Build an HTTP `HeaderValue` from a credential / token string.
///
/// Returns `ProxyError::AuthError` when the string contains characters that
/// cannot live in an HTTP header value (control bytes, CR/LF, non-ASCII).
/// Adapters call this for every header value derived from user-pasted
/// material so a malformed key surfaces as a 401 instead of panicking
/// the worker via `HeaderValue::from_str(...).unwrap()`.
pub fn auth_header_value(s: &str) -> Result<http::HeaderValue, ProxyError> {
    http::HeaderValue::from_str(s)
        .map_err(|e| ProxyError::AuthError(format!("invalid auth header value: {e}")))
}
