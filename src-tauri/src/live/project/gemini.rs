//! Gemini CLI projection: provider row -> key fields of `.env` and `settings.json`.
//!
//! - `.env`: first remove all lines matching `gemini_floor_env`, then write the target provider's;
//!   other lines (including comments, blank lines and order) are untouched.
//! - `settings.json`: change only `security.auth.selectedType` and `model.name` by key path,
//!   leaving the other keys of those objects untouched.
//!
//! Gemini has no provider-exclusive fields: the compatibility options are all environment
//! variables and are already among the key fields. The rest of the row (the whole `settings.json`
//! backfilled by older versions, non-key environment variables) is not projected; it belongs to
//! the user and the client.

use serde_json::{json, Value};

use crate::live::floor;
use crate::live::patch::dotenv::DotenvPatch;
use crate::live::patch::json::JsonPatch;
use crate::live::patch::KeyPath;

/// Google sign-in (official card).
pub const SELECTED_TYPE_OAUTH: &str = "oauth-personal";
/// API Key (third party and proxy).
pub const SELECTED_TYPE_API_KEY: &str = "gemini-api-key";

/// The two variables in the proxy contract that point to the local proxy.
pub const BASE_URL_ENV: &str = "GOOGLE_GEMINI_BASE_URL";
pub const API_KEY_ENV: &str = "GEMINI_API_KEY";
const MODEL_ENV: &str = "GEMINI_MODEL";

/// The keys a provider owns in Gemini CLI's two files.
#[derive(Debug, Clone, PartialEq)]
pub struct GeminiProjection {
    /// Key fields in `.env`, in the row's order.
    pub env: Vec<(String, String)>,
    /// `security.auth.selectedType`: decided by the provider type, not read from the row (older
    /// versions' backfill saved into the row the auth method the user temporarily chose with
    /// `/auth` in Gemini CLI, and writing it as is would send third-party cards through Google
    /// sign-in). `None` only occurs when "clearing key fields" (there is no direct-mode provider
    /// to write back).
    pub selected_type: Option<&'static str>,
    /// `model.name` (Gemini CLI's `/model` writes here). Removed from live if the row has none.
    pub model_name: Option<Value>,
}

impl GeminiProjection {
    /// Extract the key fields from a provider row (or the full configuration in the editor).
    /// `official` is determined by the caller from the provider type (`detect_gemini_auth_type`).
    pub fn of(settings: &Value, official: bool) -> Self {
        let env = settings
            .get("env")
            .and_then(Value::as_object)
            .map(|env| {
                env.iter()
                    .filter(|(key, _)| floor::gemini_floor_env(key))
                    .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        let model_name = settings
            .pointer("/config/model/name")
            .filter(|value| !value.is_null())
            .cloned();
        Self {
            env,
            selected_type: Some(if official {
                SELECTED_TYPE_OAUTH
            } else {
                SELECTED_TYPE_API_KEY
            }),
            model_name,
        }
    }

    /// Only clear the key fields, writing no values.
    pub fn empty() -> Self {
        Self {
            env: Vec::new(),
            selected_type: None,
            model_name: None,
        }
    }

    /// Proxy contract: local proxy address, placeholder Key and API Key authentication, plus the
    /// routed provider's model name.
    ///
    /// The route's other key fields (Vertex selector, project, how the Key is passed, custom
    /// headers) are not written: the client talks only to the local proxy, and the proxy connects
    /// upstream according to the routed provider. The model name follows the route: when switching
    /// to a route with a different model name, the client must change too (same as Claude Code's
    /// contract).
    pub fn proxy_contract(route: &Self, proxy_base_url: &str, placeholder: &str) -> Self {
        let mut env: Vec<(String, String)> = route
            .env
            .iter()
            .filter(|(key, _)| key == MODEL_ENV)
            .cloned()
            .collect();
        env.push((BASE_URL_ENV.to_string(), proxy_base_url.to_string()));
        env.push((API_KEY_ENV.to_string(), placeholder.to_string()));
        Self {
            env,
            selected_type: Some(SELECTED_TYPE_API_KEY),
            model_name: route.model_name.clone(),
        }
    }

    pub fn env_patch(&self) -> DotenvPatch {
        DotenvPatch {
            clear: Some(floor::gemini_floor_env),
            set: self.env.clone(),
            ..DotenvPatch::default()
        }
    }

    pub fn settings_patch(&self) -> JsonPatch {
        let mut patch = JsonPatch::default();
        match self.selected_type {
            Some(selected) => patch.set.push((selected_type_path(), json!(selected))),
            None => patch.remove.push(selected_type_path()),
        }
        match &self.model_name {
            Some(name) => patch.set.push((model_name_path(), name.clone())),
            None => patch.remove.push(model_name_path()),
        }
        patch
    }

    /// Canonical form used for digests.
    pub fn to_value(&self) -> Value {
        json!({
            "env": self.env,
            "selectedType": self.selected_type,
            "modelName": self.model_name,
        })
    }
}

pub fn selected_type_path() -> KeyPath {
    KeyPath::new(&["security", "auth", "selectedType"])
}

pub fn model_name_path() -> KeyPath {
    KeyPath::new(&["model", "name"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::patch::LivePatch;
    use std::path::Path;

    fn apply_env(projection: &GeminiProjection, pre: &str) -> String {
        String::from_utf8(
            projection
                .env_patch()
                .apply(Path::new(".env"), Some(pre.as_bytes()))
                .unwrap(),
        )
        .unwrap()
    }

    fn apply_settings(projection: &GeminiProjection, pre: &str) -> Value {
        let out = projection
            .settings_patch()
            .apply(Path::new("settings.json"), Some(pre.as_bytes()))
            .unwrap();
        serde_json::from_slice(&out).unwrap()
    }

    #[test]
    fn only_key_fields_are_projected() {
        let row = json!({
            "env": {
                "GOOGLE_GEMINI_BASE_URL": "https://b.example",
                "GEMINI_API_KEY": "key-b",
                "GEMINI_SANDBOX": "docker",
                "GEMINI_MODEL": "gemini-b",
            },
            "config": {
                "model": {"name": "gemini-b-pro", "compressionThreshold": 0.5},
                "security": {"auth": {"selectedType": "oauth-personal"}},
                "ui": {"theme": "dark"},
            },
        });
        let projection = GeminiProjection::of(&row, false);
        assert_eq!(
            projection.env,
            vec![
                ("GOOGLE_GEMINI_BASE_URL".into(), "https://b.example".into()),
                ("GEMINI_API_KEY".into(), "key-b".into()),
                ("GEMINI_MODEL".into(), "gemini-b".into()),
            ]
        );
        // An oauth-personal backfilled into the row does not count: third-party cards always use
        // an API Key.
        assert_eq!(projection.selected_type, Some(SELECTED_TYPE_API_KEY));
        assert_eq!(projection.model_name, Some(json!("gemini-b-pro")));
    }

    #[test]
    fn env_switch_keeps_user_lines_and_clears_the_previous_route() {
        let vertex = GeminiProjection::of(
            &json!({"env": {"GOOGLE_GENAI_USE_VERTEXAI": "true", "GOOGLE_CLOUD_PROJECT": "p"}}),
            false,
        );
        let pre = "# mine\nGEMINI_SANDBOX=docker\nGEMINI_API_KEY=key-a\nDEBUG=1\nGOOGLE_GEMINI_BASE_URL=https://a.example\n";
        assert_eq!(
            apply_env(&vertex, pre),
            "# mine\nGEMINI_SANDBOX=docker\nDEBUG=1\nGOOGLE_GENAI_USE_VERTEXAI=true\nGOOGLE_CLOUD_PROJECT=p\n"
        );
    }

    #[test]
    fn settings_switch_touches_only_the_two_key_paths() {
        let official = GeminiProjection::of(&json!({"env": {}}), true);
        let pre = r#"{"model": {"name": "gemini-a", "compressionThreshold": 0.5}, "security": {"auth": {"selectedType": "gemini-api-key", "useExternal": true}}, "mcpServers": {"x": {"command": "y"}}}"#;
        assert_eq!(
            apply_settings(&official, pre),
            json!({
                "model": {"compressionThreshold": 0.5},
                "security": {"auth": {"selectedType": "oauth-personal", "useExternal": true}},
                "mcpServers": {"x": {"command": "y"}},
            })
        );
    }

    #[test]
    fn proxy_contract_points_the_route_at_the_local_proxy() {
        let route = GeminiProjection::of(
            &json!({"env": {
                "GOOGLE_GEMINI_BASE_URL": "https://b.example",
                "GEMINI_API_KEY": "real",
                "GEMINI_API_KEY_AUTH_MECHANISM": "bearer",
                "GEMINI_MODEL": "m",
            }}),
            false,
        );
        let contract =
            GeminiProjection::proxy_contract(&route, "http://127.0.0.1:15721", "PROXY_MANAGED");
        assert_eq!(
            contract.env,
            vec![
                ("GEMINI_MODEL".into(), "m".into()),
                (BASE_URL_ENV.into(), "http://127.0.0.1:15721".into()),
                (API_KEY_ENV.into(), "PROXY_MANAGED".into()),
            ]
        );
        assert_eq!(contract.selected_type, Some(SELECTED_TYPE_API_KEY));
    }
}
