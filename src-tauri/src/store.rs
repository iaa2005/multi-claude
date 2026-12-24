use crate::database::Database;
use crate::proxy::providers::codex_oauth_auth::CodexOAuthManager;
use crate::services::{ProxyService, UsageCache};
use std::sync::Arc;

/// Global application state
#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Database>,
    pub proxy_service: ProxyService,
    pub usage_cache: Arc<UsageCache>,
    // Fine-grained locks are already used internally (accounts/access_tokens/refresh_locks) and
    // all methods take `&self`, so no outer RwLock is needed; this avoids the cascading blocking
    // caused by holding a coarse-grained lock across network refreshes.
    pub codex_oauth_manager: Arc<CodexOAuthManager>,
}

impl AppState {
    /// Create new application state
    pub fn new(db: Arc<Database>) -> Self {
        let codex_oauth_manager =
            Arc::new(CodexOAuthManager::new(crate::config::get_app_config_dir()));
        let proxy_service = ProxyService::new(db.clone());

        Self {
            db,
            proxy_service,
            usage_cache: Arc::new(UsageCache::new()),
            codex_oauth_manager,
        }
    }
}
