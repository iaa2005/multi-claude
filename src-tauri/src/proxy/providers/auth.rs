//! Authentication Types
//!
//! Defines auth info and auth strategies, supporting the authentication methods of various
//! upstream providers.

/// Auth info
///
/// Contains the API Key and the corresponding auth strategy
#[derive(Debug, Clone)]
pub struct AuthInfo {
    /// API Key
    pub api_key: String,
    /// Auth strategy
    pub strategy: AuthStrategy,
    /// OAuth access_token (for the GoogleOAuth strategy)
    pub access_token: Option<String>,
}

impl AuthInfo {
    /// Create new auth info
    pub fn new(api_key: String, strategy: AuthStrategy) -> Self {
        Self {
            api_key,
            strategy,
            access_token: None,
        }
    }

    /// Create auth info with an access_token (for OAuth)
    pub fn with_access_token(api_key: String, access_token: String) -> Self {
        Self {
            api_key,
            strategy: AuthStrategy::GoogleOAuth,
            access_token: Some(access_token),
        }
    }

    /// Return the masked API Key (for log output)
    ///
    /// Shows the first 4 and last 4 characters, with `...` in between; if the key is shorter than
    /// 8 characters, returns `***`
    #[allow(dead_code)]
    pub fn masked_key(&self) -> String {
        if self.api_key.chars().count() > 8 {
            let prefix: String = self.api_key.chars().take(4).collect();
            let suffix: String = self
                .api_key
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("{prefix}...{suffix}")
        } else {
            "***".to_string()
        }
    }

    /// Return the masked access_token (for log output)
    #[allow(dead_code)]
    pub fn masked_access_token(&self) -> Option<String> {
        self.access_token.as_ref().map(|token| {
            if token.chars().count() > 8 {
                let prefix: String = token.chars().take(4).collect();
                let suffix: String = token
                    .chars()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                format!("{prefix}...{suffix}")
            } else {
                "***".to_string()
            }
        })
    }
}

/// Auth strategy
///
/// Different providers use different authentication methods
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthStrategy {
    /// Anthropic authentication
    /// - Header: `x-api-key: <api_key>`
    /// - Header: `anthropic-version: 2023-06-01`
    Anthropic,

    /// Claude relay service authentication (Bearer only, no x-api-key)
    ///
    /// - Header: `Authorization: Bearer <api_key>`
    ///
    /// For relay services that don't support x-api-key
    ClaudeAuth,

    /// Bearer Token authentication (OpenAI etc.)
    ///
    /// - Header: `Authorization: Bearer <api_key>`
    Bearer,

    /// Google API Key authentication
    ///
    /// - Header: `x-goog-api-key: <api_key>`
    Google,

    /// Google OAuth authentication
    ///
    /// - Header: `Authorization: Bearer <access_token>`
    ///
    /// For scenarios that need OAuth, such as Gemini CLI
    GoogleOAuth,

    /// GitHub Copilot authentication
    ///
    /// - Header: `Authorization: Bearer <copilot_token>`
    ///
    /// Uses a dynamically obtained Copilot Token (obtained through the GitHub OAuth device code
    /// flow)
    GitHubCopilot,

    /// Codex OAuth authentication (ChatGPT Plus/Pro)
    ///
    /// - Header: `Authorization: Bearer <access_token>`
    /// - Header: `ChatGPT-Account-Id: <account_id>` (injected by the forwarder)
    /// - Header: `originator: codex_cli_rs` + `version: <codex version>` (sent as a pair, the
    ///   backend routes model cohorts by them)
    ///
    /// Uses a dynamically obtained OpenAI access_token (obtained through the Device Code flow)
    CodexOAuth,

    /// xAI OAuth (Grok API)
    ///
    /// - Header: `Authorization: Bearer <access_token>`
    ///
    /// The access token is obtained through the xAI Device Code flow and injected dynamically by
    /// the forwarder.
    XaiOAuth,

    /// Anthropic OAuth (claude.ai account login, i.e. the "1P 连接" (1P connection) of Claude Code /
    /// Claude Desktop)
    ///
    /// - Header: `Authorization: Bearer <access_token>`
    /// - Header: `anthropic-beta: oauth-2025-04-20`
    ///
    /// The OAuth token goes through `Authorization: Bearer`, not `x-api-key`. The token comes from
    /// `~/.claude/.credentials.json` (written when Claude Code logs in, with a scope containing
    /// `user:inference`), read dynamically by the forwarder and refreshed with the refresh_token
    /// when expired. No API key needed.
    AnthropicOAuth,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_masked_key_long() {
        let auth = AuthInfo::new("sk-1234567890abcdef".to_string(), AuthStrategy::Bearer);
        assert_eq!(auth.masked_key(), "sk-1...cdef");
    }

    #[test]
    fn test_masked_key_short() {
        let auth = AuthInfo::new("short".to_string(), AuthStrategy::Bearer);
        assert_eq!(auth.masked_key(), "***");
    }

    #[test]
    fn test_masked_key_exactly_8() {
        let auth = AuthInfo::new("12345678".to_string(), AuthStrategy::Bearer);
        assert_eq!(auth.masked_key(), "***");
    }

    #[test]
    fn test_masked_key_9_chars() {
        let auth = AuthInfo::new("123456789".to_string(), AuthStrategy::Bearer);
        assert_eq!(auth.masked_key(), "1234...6789");
    }

    #[test]
    fn test_masked_key_utf8_safe() {
        let auth = AuthInfo::new("测试⚠️1234567890".to_string(), AuthStrategy::Bearer);
        let masked = auth.masked_key();
        assert!(!masked.is_empty());
    }

    #[test]
    fn test_auth_strategy_equality() {
        assert_eq!(AuthStrategy::Anthropic, AuthStrategy::Anthropic);
        assert_ne!(AuthStrategy::Anthropic, AuthStrategy::Bearer);
        assert_ne!(AuthStrategy::Bearer, AuthStrategy::Google);
        assert_ne!(AuthStrategy::CodexOAuth, AuthStrategy::XaiOAuth);
    }

    #[test]
    fn test_auth_info_new_has_no_access_token() {
        let auth = AuthInfo::new("api-key".to_string(), AuthStrategy::Bearer);
        assert!(auth.access_token.is_none());
    }

    #[test]
    fn test_auth_info_with_access_token() {
        let auth = AuthInfo::with_access_token(
            "refresh-token".to_string(),
            "ya29.access-token-12345".to_string(),
        );
        assert_eq!(auth.api_key, "refresh-token");
        assert_eq!(auth.strategy, AuthStrategy::GoogleOAuth);
        assert_eq!(
            auth.access_token,
            Some("ya29.access-token-12345".to_string())
        );
    }

    #[test]
    fn test_masked_access_token_long() {
        let auth =
            AuthInfo::with_access_token("refresh".to_string(), "ya29.1234567890abcdef".to_string());
        assert_eq!(auth.masked_access_token(), Some("ya29...cdef".to_string()));
    }

    #[test]
    fn test_masked_access_token_utf8_safe() {
        let auth =
            AuthInfo::with_access_token("refresh".to_string(), "令牌⚠️1234567890".to_string());
        let masked = auth.masked_access_token().unwrap();
        assert!(!masked.is_empty());
    }

    #[test]
    fn test_masked_access_token_short() {
        let auth = AuthInfo::with_access_token("refresh".to_string(), "short".to_string());
        assert_eq!(auth.masked_access_token(), Some("***".to_string()));
    }

    #[test]
    fn test_masked_access_token_none() {
        let auth = AuthInfo::new("api-key".to_string(), AuthStrategy::Bearer);
        assert!(auth.masked_access_token().is_none());
    }

    #[test]
    fn test_claude_auth_strategy() {
        let auth = AuthInfo::new("sk-test".to_string(), AuthStrategy::ClaudeAuth);
        assert_eq!(auth.strategy, AuthStrategy::ClaudeAuth);
        assert_ne!(auth.strategy, AuthStrategy::Anthropic);
        assert_ne!(auth.strategy, AuthStrategy::Bearer);
    }

    #[test]
    fn test_google_oauth_strategy() {
        let auth = AuthInfo::new("refresh-token".to_string(), AuthStrategy::GoogleOAuth);
        assert_eq!(auth.strategy, AuthStrategy::GoogleOAuth);
        assert_ne!(auth.strategy, AuthStrategy::Google);
    }

    #[test]
    fn test_all_strategies_are_distinct() {
        let strategies = [
            AuthStrategy::Anthropic,
            AuthStrategy::ClaudeAuth,
            AuthStrategy::Bearer,
            AuthStrategy::Google,
            AuthStrategy::GoogleOAuth,
            AuthStrategy::GitHubCopilot,
            AuthStrategy::CodexOAuth,
        ];

        for (i, s1) in strategies.iter().enumerate() {
            for (j, s2) in strategies.iter().enumerate() {
                if i == j {
                    assert_eq!(s1, s2);
                } else {
                    assert_ne!(s1, s2);
                }
            }
        }
    }
}
