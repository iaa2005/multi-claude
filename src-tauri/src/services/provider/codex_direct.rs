//! Writes Codex's client files: in `config.toml` only the key fields and exclusive fields are
//! replaced and no other bytes are touched; `auth.json`, the model catalog, the managed account
//! login marker and the login stash are committed in the same operation as it, and after a crash
//! are rolled forward or discarded according to pending.
//!
//! All entry points that write Codex live (switching, adding the first provider, editing the
//! current provider, syncing, universal provider, entering/leaving the proxy) go through here. No
//! backfill, no merging of common config snippets, no restoring of MCP: these settings stay in
//! live to begin with.
//!
//! Three steps:
//! 1. [`prepare`]: do what needs the network before taking the write lock (get the managed
//!    account's token, adopt the refresh token rotated by the Codex CLI);
//! 2. [`plan`]: compute the `config.toml` patch, model catalog and proxy contract in memory; if
//!    the row has a problem, error out here and write nothing;
//! 3. [`run`]: take the write lock, read live's `auth.json` to decide what happens to it (see
//!    `codex_login`), then set the route table's `requires_openai_auth` according to whether there
//!    is a login on disk, and commit together.

use serde_json::{Map, Value};
use toml_edit::{Item, Table, Value as TomlValue};

use crate::app_config::AppType;
use crate::codex_config::{
    codex_auth_has_credential_login_material, codex_config_auth_store_mode,
    codex_disables_web_search, codex_live_auth_is_managed_chatgpt_login,
    codex_managed_oauth_marker_bytes, extract_codex_auth_api_key, get_codex_auth_path,
    get_codex_config_path, get_codex_managed_oauth_live_auth_marker_path,
    get_codex_model_catalog_path, plan_codex_model_catalog, CodexAuthStoreMode,
};
use crate::codex_config::{
    plan_codex_stack_catalog, CodexCatalogRow, CodexStackCatalogMember, CodexStackRoute,
};
use crate::config::sorted_json_bytes;
use crate::database::Database;
use crate::error::AppError;
use crate::live::engine::{digest, read_current, DeviceStore, LiveFile};
use crate::live::patch::toml::{value_text, TomlDocPatch, TomlSteps};
use crate::live::patch::{Guarded, LivePatch, WholeFile};
use crate::live::project::codex::{
    official_mirror_table, proxy_route_table, requires_openai_auth, row_catalog_pointer,
    without_row_catalog, CodexConfigPatch, CodexProjection, KnownTable, Route, RouteAuth,
    RouteWrite, RowInput, ROUTE_ID, WEB_SEARCH_DISABLED,
};
use crate::mode::contract::CONTRACT_VERSION;
use crate::mode::operation::{AppWrite, FileChange, OperationReport};
use crate::mode::stack::Member;
use crate::mode::state::{Contract, PendingTarget};
use crate::provider::Provider;
use crate::proxy::providers::codex_oauth_auth::CodexLiveAuthSwitchGuard;
use crate::proxy::providers::codex_oauth_auth::CodexOAuthManager;
use crate::services::subscription::CodexKeychainLogin;
use std::sync::Arc;

use super::codex_login::{self, AuthInput, AuthPlan, AuthTarget, LoginStash, STASH_FILENAME};
use super::codex_official_models::{self, NativeRows, OfficialLogin, OfficialSkip};
use super::ProviderService;

fn app() -> &'static str {
    AppType::Codex.as_str()
}

/// Official card: `category == "official"`, or recognized by `is_codex_official_provider` (cards
/// from early managed account binding that saved no category).
pub(crate) fn is_official(provider: &Provider) -> bool {
    provider.category.as_deref() == Some("official")
        || crate::proxy::providers::is_codex_official_provider(provider)
}

fn managed_account(provider: &Provider) -> Option<String> {
    ProviderService::managed_codex_oauth_account_id(provider)
}

/// The local proxy's address given to Codex (with `/v1`); the proxy need not be running: used when
/// writing the dormant table for official direct.
pub(crate) fn configured_proxy_base_url(db: &Database) -> String {
    let (address, port) = db.get_proxy_client_endpoint_sync();
    let port = if port == 0 {
        crate::proxy::types::ProxyConfig::default().listen_port
    } else {
        port
    };
    format!(
        "{}/v1",
        crate::services::proxy::proxy_origin(&address, port)
    )
}

/// Whether `config_text` is the proxy's official route (points to the local proxy, but without the
/// placeholder Key).
pub(crate) fn routes_official_to_proxy(db: &Database, config_text: &str) -> bool {
    let (address, port) = db.get_proxy_client_endpoint_sync();
    crate::codex_config::codex_config_routes_official_to_proxy(config_text, |url| {
        is_proxy_base_url(url, &address, port)
    })
}

/// Whether `url` (with the trailing `/` removed) is the local proxy's address given to Codex. When
/// the port is configured as 0, the proxy uses a system-assigned port, so only the host and path
/// are checked.
fn is_proxy_base_url(url: &str, address: &str, port: u16) -> bool {
    let origin = crate::services::proxy::proxy_origin(address, port);
    if port != 0 {
        return url == format!("{origin}/v1");
    }
    // `http://127.0.0.1:0` → `http://127.0.0.1:`
    let host = origin.strip_suffix('0').unwrap_or(&origin);
    url.strip_prefix(host)
        .and_then(|rest| rest.strip_suffix("/v1"))
        .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

/// What to write it as.
#[derive(Clone, Copy)]
pub(crate) enum Target<'a> {
    /// Direct: this provider (`None`: no direct provider, only clear the key fields).
    Direct(Option<&'a Provider>),
    /// Proxy contract: the route provider; `base_url` is the local proxy's address given to Codex
    /// (with `/v1`); `stack` is the published Stack providers (excluding the route one); when
    /// empty it is byte-for-byte identical to having no Stack models.
    Proxy {
        route: &'a Provider,
        base_url: &'a str,
        stack: &'a [Member],
    },
}

/// Who wrote the current live: used to delete the exclusive fields it brought in, to recognize the
/// managed account being switched away from, and to decide whether the user has logged out.
#[derive(Clone, Copy)]
pub(crate) enum Owner<'a> {
    Provider(&'a Provider),
    /// Proxy contract; `route` is the route provider corresponding to the contract (when it can be
    /// found).
    Contract {
        contract: &'a Contract,
        route: Option<&'a Provider>,
    },
    None,
}

impl<'a> Owner<'a> {
    fn provider(&self) -> Option<&'a Provider> {
        match self {
            Self::Provider(provider) => Some(provider),
            Self::Contract { route, .. } => *route,
            Self::None => None,
        }
    }
}

/// Managed account credentials and official model rows prepared before taking the write lock.
#[derive(Default)]
pub(crate) struct Prepared {
    /// The target managed account and its login.
    target_login: Option<(String, Value)>,
    /// The managed account being switched away from, and the on-disk refresh token recorded after
    /// adopting the CLI rotation.
    outgoing: Option<(String, CodexLiveAuthSwitchGuard)>,
    /// Official rows in the catalog when official is the route and Stack models are published
    /// ([`prepare_official_rows`]).
    native: Option<NativeRows>,
    /// Codex's login in the keychain, read before taking the lock (see [`prepare_official_rows`]):
    /// the keychain is not covered by the write lock, and `security` may pop up an authorization
    /// dialog, so the write lock must not wait for the user to click. If absent inside the lock,
    /// treat as unreadable.
    keychain: Option<CodexKeychainLogin>,
}

fn target_provider<'a>(target: &Target<'a>) -> Option<&'a Provider> {
    match target {
        Target::Direct(provider) => *provider,
        Target::Proxy { route, .. } => Some(route),
    }
}

fn target_account(target: &Target<'_>) -> Option<String> {
    target_provider(target)
        .filter(|provider| is_official(provider))
        .and_then(managed_account)
}

/// Gets the target managed account's login (refreshing the token if needed), and adopts the
/// refresh token rotated by the Codex CLI before switching away from a managed account. Both may
/// need the network, so this is done before taking the write lock.
pub(crate) fn prepare(
    manager: &Arc<CodexOAuthManager>,
    owner: &Owner<'_>,
    target: &Target<'_>,
) -> Result<Prepared, AppError> {
    let target_account = target_account(target);
    let target_login = match &target_account {
        Some(account) => Some((
            account.clone(),
            super::live::get_codex_managed_oauth_live_auth_value(manager.clone(), account.clone())?,
        )),
        None => None,
    };
    let outgoing = match owner
        .provider()
        .and_then(managed_account)
        .filter(|account| target_account.as_ref() != Some(account))
    {
        Some(account) => {
            let guard = super::live::prepare_codex_managed_oauth_live_auth_switch_away(
                manager.clone(),
                account.clone(),
            )?;
            Some((account, guard))
        }
        None => None,
    };
    Ok(Prepared {
        target_login,
        outgoing,
        ..Prepared::default()
    })
}

/// When official is the route and Stack models are published, gets the official model rows
/// according to the login Codex will use after the operation. It may need the network, so like
/// [`prepare`] it is done before taking the write lock; the login is predicted from unlocked
/// reads, and after taking the lock [`run_with_edits`] checks it again against the real input.
///
/// Reading the keychain (`security` may wait for the user to click the authorization box) and
/// getting official rows (runs a Codex subprocess, up to 10 seconds of network) are done on the
/// blocking thread pool, not occupying async runtime worker threads.
pub(crate) async fn prepare_official_rows(
    db: &Database,
    owner: &Owner<'_>,
    target: &Target<'_>,
    prepared: &mut Prepared,
) -> Result<(), AppError> {
    let Target::Proxy { route, stack, .. } = target else {
        return Ok(());
    };
    if !needs_official_rows(route, stack) {
        return Ok(());
    }
    if matches!(
        codex_config_auth_store_mode(&read_config_text()),
        CodexAuthStoreMode::Keyring | CodexAuthStoreMode::Auto
    ) {
        prepared.keychain = Some(off_runtime(codex_official_models::keychain_login).await?);
    }
    let login = predicted_official_login(db, owner, target, prepared)?;
    let rows = off_runtime(move || codex_official_models::rows_for_switch(&login)).await?;
    // Getting official rows takes up to 10 seconds, during which Codex may switch accounts in the
    // keychain. Read it once more after getting them, check against this read after taking the
    // lock (see `run_with_edits`), and stop if the account changed.
    if rows.identity().is_some() && prepared.keychain.is_some() {
        prepared.keychain = Some(off_runtime(codex_official_models::keychain_login).await?);
    }
    prepared.native = Some(rows);
    Ok(())
}

/// Done on the blocking thread pool, not occupying async runtime worker threads.
pub(crate) async fn off_runtime<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, AppError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| AppError::Message(format!("后台线程异常退出: {error}")))
}

/// Official is the route and Stack models are published: the catalog must list all official
/// models.
pub(crate) fn needs_official_rows(route: &Provider, stack: &[Member]) -> bool {
    !stack.is_empty() && is_official(route)
}

/// Predicts from unlocked reads the login Codex will use after this operation (`Ok` only if it can
/// fetch the official list, otherwise it carries the reason it cannot). If the keychain was not
/// read in advance (callers other than [`prepare_official_rows`]), read it when needed; the caller
/// must be on a blocking thread.
pub(crate) fn predicted_official_login(
    db: &Database,
    owner: &Owner<'_>,
    target: &Target<'_>,
    prepared: &Prepared,
) -> Result<Result<OfficialLogin, OfficialSkip>, AppError> {
    // First compute once without official rows to get what happens to auth.json this time (the
    // catalog is computed only in the second pass).
    let planned = plan(db, owner, target, prepared)?;
    let live = read_current(&get_codex_auth_path())
        .ok()
        .flatten()
        .map(|bytes| serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null));
    let stash = load_stash(
        &DeviceStore::for_device(),
        &planned.official_logins,
        live.as_ref(),
    )
    .stash;
    let auth_plan = codex_login::plan(AuthInput {
        live: live.as_ref(),
        live_is_managed: live_is_managed(prepared, live.as_ref()),
        third_party_keys: &planned.retired_keys,
        leaving_official: planned.leaving_official.as_ref(),
        target: auth_target(&planned.auth),
        stash,
    });
    let keychain = || {
        prepared
            .keychain
            .clone()
            .unwrap_or_else(codex_official_models::keychain_login)
    };
    Ok(
        login_after(&auth_plan, live.as_ref(), &read_config_text(), keychain)
            .ok_or(OfficialSkip::NoLogin)
            .and_then(|auth| OfficialLogin::of(&auth)),
    )
}

/// The login Codex will actually use after the operation, according to
/// `cli_auth_credentials_store`: file looks at `auth.json` after the operation; keyring looks at
/// the system keychain (MultiClaude does not change it); auto uses the keychain if it has one, and
/// behaves like file only if it definitely has none (when the keychain cannot be read, Codex may
/// be using another login, and `auth.json` cannot stand in); ephemeral and unrecognized values
/// have none. `keychain` is called only when the keychain must be checked.
fn login_after(
    auth_plan: &AuthPlan,
    live: Option<&Value>,
    config_text: &str,
    keychain: impl FnOnce() -> CodexKeychainLogin,
) -> Option<Value> {
    let from_file = || match &auth_plan.auth {
        None => live.cloned(),
        Some(None) => None,
        Some(Some(auth)) => Some(auth.clone()),
    };
    match codex_config_auth_store_mode(config_text) {
        CodexAuthStoreMode::File => from_file(),
        CodexAuthStoreMode::Keyring => match keychain() {
            CodexKeychainLogin::Found(login) => Some(login),
            CodexKeychainLogin::Missing | CodexKeychainLogin::Unknown => None,
        },
        CodexAuthStoreMode::Auto => match keychain() {
            CodexKeychainLogin::Found(login) => Some(login),
            CodexKeychainLogin::Missing => from_file(),
            CodexKeychainLogin::Unknown => None,
        },
        CodexAuthStoreMode::Ephemeral | CodexAuthStoreMode::Unknown => None,
    }
}

/// Live's `config.toml` (empty when unreadable).
pub(crate) fn read_config_text() -> String {
    read_current(&get_codex_config_path())
        .ok()
        .flatten()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

/// Whether live's `auth.json` is the login of a managed account involved this time (must be
/// cleared when switching away, not stashed). A deleted managed account has given up ownership:
/// its login left on disk is treated as the user's own login.
fn live_is_managed(prepared: &Prepared, live: Option<&Value>) -> bool {
    let managed_accounts: Vec<&str> = prepared
        .outgoing
        .iter()
        .filter(|(_, guard)| !matches!(guard, CodexLiveAuthSwitchGuard::MissingAccount))
        .map(|(account, _)| account.as_str())
        .chain(
            prepared
                .target_login
                .iter()
                .map(|(account, _)| account.as_str()),
        )
        .collect();
    live.is_some_and(|auth| {
        managed_accounts
            .iter()
            .any(|account| codex_live_auth_is_managed_chatgpt_login(auth, account))
    })
}

fn auth_target(goal: &AuthGoal) -> AuthTarget<'_> {
    match goal {
        AuthGoal::ThirdParty => AuthTarget::ThirdParty {
            preserve: crate::settings::preserve_codex_official_auth_on_switch(),
        },
        AuthGoal::KeepNative => AuthTarget::ProxyThirdParty,
        AuthGoal::Official(row_auth) => AuthTarget::Official { row_auth },
        AuthGoal::Managed(auth) => AuthTarget::Managed { auth },
    }
}

fn project(provider: &Provider) -> Result<CodexProjection, AppError> {
    CodexProjection::of(&RowInput {
        settings: &provider.settings_config,
        official: is_official(provider),
        proxy_injected_oauth: provider.uses_proxy_injected_oauth(),
    })
}

/// This provider's exclusive fields, including `web_search` (`"disabled"` when needed).
fn exclusive_of(provider: &Provider, projection: &CodexProjection) -> Vec<(String, TomlValue)> {
    let mut exclusive = projection.exclusive.clone();
    let profile = crate::proxy::providers::resolve_codex_catalog_tool_profile(provider);
    if codex_disables_web_search(
        &provider.settings_config,
        &projection.catalog_input_text(),
        profile,
    ) {
        exclusive.retain(|(key, _)| key != "web_search");
        exclusive.push((
            "web_search".to_string(),
            TomlValue::from(WEB_SEARCH_DISABLED),
        ));
    }
    exclusive
}

/// Exclusive fields brought in by the provider live currently corresponds to: deleted on switching
/// away if the value is still the same.
pub(crate) fn outgoing_exclusive(owner: &Owner<'_>) -> Vec<(String, TomlValue)> {
    match owner {
        Owner::Provider(provider) => match project(provider) {
            Ok(projection) => exclusive_of(provider, &projection),
            Err(err) => {
                log::warn!(
                    "无法投影 Codex 供应商 {} 的独有字段，切走时不清理它们: {err}",
                    provider.id
                );
                Vec::new()
            }
        },
        Owner::Contract { contract, .. } => contract
            .exclusive
            .iter()
            .filter_map(|(key, value)| {
                let literal = value.as_str()?.parse::<TomlValue>().ok()?;
                Some((key.clone(), literal))
            })
            .collect(),
        Owner::None => Vec::new(),
    }
}

/// What all the Codex rows in the database can prove: which tables their projections wrote,
/// third-party Keys, and the logins stored in official cards (used when the login stash is first
/// created).
struct RowFacts {
    retired: Vec<KnownTable>,
    third_party_keys: Vec<String>,
    official_logins: Vec<Value>,
}

fn row_facts(db: &Database) -> Result<RowFacts, AppError> {
    let mut facts = RowFacts {
        retired: Vec::new(),
        third_party_keys: Vec::new(),
        official_logins: Vec::new(),
    };
    for provider in db.get_all_providers(app())?.values() {
        let auth = provider.settings_config.get("auth");
        if is_official(provider) {
            if managed_account(provider).is_none() {
                if let Some(auth) =
                    auth.filter(|auth| codex_auth_has_credential_login_material(auth))
                {
                    facts.official_logins.push(auth.clone());
                }
            }
            continue;
        }
        if let Some(key) = auth.and_then(extract_codex_auth_api_key) {
            facts.third_party_keys.push(key);
        }
        let Some(doc) = provider
            .settings_config
            .get("config")
            .and_then(Value::as_str)
            .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
        else {
            continue;
        };
        let providers = doc.get("model_providers").and_then(Item::as_table_like);
        let base_url_of = |id: &str| {
            providers
                .and_then(|table| table.get(id))
                .and_then(Item::as_table_like)
                .and_then(|table| table.get("base_url"))
                .and_then(Item::as_str)
                .map(|url| url.trim().to_string())
        };
        // When old versions wrote the whole file, the route table used the row's own id (custom
        // is what MultiClaude writes now, so it does not count).
        let selector = doc
            .get("model_provider")
            .and_then(Item::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty() && *id != ROUTE_ID);
        if let Some((id, base_url)) = selector.and_then(|id| Some((id, base_url_of(id)?))) {
            facts.retired.push(KnownTable {
                id: id.to_string(),
                base_url,
            });
        }
        if let Some(base_url) = doc
            .get("openai_base_url")
            .and_then(Item::as_str)
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty())
        {
            facts.retired.push(KnownTable {
                id: "cc-switch".to_string(),
                base_url,
            });
        }
    }
    Ok(facts)
}

/// What happens to `auth.json` (owned version, converted to `codex_login::AuthTarget` in [`run`]).
#[derive(Debug, Clone)]
enum AuthGoal {
    ThirdParty,
    /// The proxy's third-party route, or no direct provider: do not touch the native login, only
    /// clear the managed account's login.
    KeepNative,
    Official(Value),
    Managed(Value),
}

/// The `auth` in the row (empty object when absent).
fn row_auth(provider: &Provider) -> Value {
    provider
        .settings_config
        .get("auth")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()))
}

/// One Codex write computed in memory.
pub(crate) struct Planned {
    config: CodexConfigPatch,
    /// Credential source of the third-party route table: at write time, `requires_openai_auth` is
    /// set according to whether there is a login on disk.
    stamp: Option<RouteAuth>,
    catalog: Option<Vec<u8>>,
    auth: AuthGoal,
    /// The card switched away from is an official card with no bound managed account: the `auth`
    /// in its row.
    leaving_official: Option<Value>,
    retired_keys: Vec<String>,
    official_logins: Vec<Value>,
    /// Which login's official list the official rows in the catalog were taken from: checked
    /// against the actual target login after taking the write lock.
    native_identity: Option<String>,
    /// Proxy contract (also computed for direct, where it is unused).
    pub contract: Contract,
}

impl Planned {
    /// The `config.toml` patch (for editor display: a switch projection applied to live in
    /// memory).
    pub(crate) fn config(&self) -> &CodexConfigPatch {
        &self.config
    }
}

/// Computes the content to write; if the row has a problem (e.g. it would send the official login
/// to a third party), error out here and write nothing.
pub(crate) fn plan(
    db: &Database,
    owner: &Owner<'_>,
    target: &Target<'_>,
    prepared: &Prepared,
) -> Result<Planned, AppError> {
    let facts = row_facts(db)?;
    let provider = target_provider(target);
    let projection = provider.map(project).transpose()?;

    let (top, mut nested, mut exclusive) = match (&projection, provider) {
        (Some(projection), Some(provider)) => (
            projection.top.clone(),
            projection.nested.clone(),
            exclusive_of(provider, projection),
        ),
        _ => (Vec::new(), Vec::new(), Vec::new()),
    };

    let official = provider.is_some_and(is_official);
    let managed_login = prepared.target_login.as_ref().map(|(_, auth)| auth.clone());
    let (route, stamp, auth) = match (target, &projection) {
        (Target::Direct(None), _) | (_, None) => (RouteWrite::Default, None, AuthGoal::KeepNative),
        (Target::Direct(Some(provider)), Some(projection)) => {
            let auth = match &managed_login {
                Some(login) => AuthGoal::Managed(login.clone()),
                None if official => AuthGoal::Official(row_auth(provider)),
                None => AuthGoal::ThirdParty,
            };
            match &projection.route {
                Route::Official if crate::settings::unify_codex_session_history() => {
                    (RouteWrite::OfficialMirror, None, auth)
                }
                Route::Official => (
                    RouteWrite::Official {
                        dormant_base_url: configured_proxy_base_url(db),
                    },
                    None,
                    auth,
                ),
                Route::Custom { table, auth: kind } => {
                    (RouteWrite::Custom(table.clone()), Some(*kind), auth)
                }
                Route::BuiltIn { id, table } => (
                    RouteWrite::BuiltIn {
                        id: id.clone(),
                        table: table.clone(),
                    },
                    None,
                    auth,
                ),
                Route::Default => (RouteWrite::Default, None, auth),
            }
        }
        (
            Target::Proxy {
                route, base_url, ..
            },
            Some(_),
        ) => {
            if official {
                let auth = match &managed_login {
                    Some(login) => AuthGoal::Managed(login.clone()),
                    None => AuthGoal::Official(row_auth(route)),
                };
                (
                    RouteWrite::OfficialProxy {
                        base_url: base_url.to_string(),
                        unified: crate::settings::unify_codex_session_history(),
                    },
                    None,
                    auth,
                )
            } else {
                (
                    RouteWrite::Custom(proxy_route_table(ROUTE_ID, base_url, false)),
                    Some(RouteAuth::Bearer),
                    AuthGoal::KeepNative,
                )
            }
        }
    };

    let stack = match target {
        Target::Proxy { stack, .. } => *stack,
        Target::Direct(_) => &[],
    };
    // In aggregation mode subagents follow the main model (chosen by the user in the model
    // picker), and as with Claude Code nothing is written: the row holds the route provider's
    // model names, and after the main model is changed to another provider's Stack model,
    // subagents would be silently sent back to the route provider.
    if !stack.is_empty() {
        nested.retain(|(path, _)| !is_subagent_key(path));
    }
    let stack_catalog = match (provider, &projection) {
        (Some(provider), Some(projection)) => stack_catalog(provider, projection, stack, prepared)?,
        _ => None,
    };
    let catalog = match (stack_catalog, provider, &projection) {
        (Some(catalog), _, _) => {
            // Window-type global keys override every row in the catalog; each provider writes
            // them into its own row instead.
            exclusive.retain(|(key, _)| !STACK_SUNK_WINDOW_KEYS.contains(&key.as_str()));
            Some(catalog)
        }
        (None, Some(provider), Some(projection)) => {
            plan_codex_model_catalog(
                &provider.settings_config,
                &projection.catalog_input_text(),
                crate::proxy::providers::resolve_codex_catalog_tool_profile(provider),
            )?
            .catalog
        }
        _ => None,
    };
    let catalog = catalog
        .map(|catalog| sorted_json_bytes(&catalog))
        .transpose()?;

    let leaving_official = owner
        .provider()
        .filter(|provider| is_official(provider) && managed_account(provider).is_none())
        .map(row_auth);

    let config = CodexConfigPatch {
        top,
        nested,
        exclusive,
        outgoing: outgoing_exclusive(owner),
        route,
        catalog: catalog.is_some(),
        retired: facts.retired,
    };
    let official_login = match &auth {
        AuthGoal::Official(row_auth) => codex_login::official_login_requirement(row_auth),
        _ => None,
    };
    let contract = contract_of(
        target,
        &config,
        catalog.as_deref(),
        prepared,
        official_login.as_deref(),
    );
    Ok(Planned {
        config,
        stamp,
        catalog,
        auth,
        leaving_official,
        retired_keys: facts.third_party_keys,
        official_logins: facts.official_logins,
        native_identity: prepared
            .native
            .as_ref()
            .and_then(NativeRows::identity)
            .map(str::to_string),
        contract,
    })
}

/// Whether it can be added to Stack: the config must parse. Members that break later are skipped
/// in the catalog (see [`stack_catalog`]).
pub(crate) fn check_stack_member(provider: &Provider) -> Result<(), AppError> {
    project(provider).map(|_| ()).map_err(|error| {
        AppError::Message(format!(
            "「{name}」的配置有问题，不能加入聚合 (The configuration of \"{name}\" is invalid, so it cannot join the aggregation): {error}",
            name = provider.name
        ))
    })
}

/// The route provider's row specifies its own managed model catalog file (`model_catalog_json`):
/// Codex reads only that file, and Stack models cannot be merged into it.
pub(crate) fn route_owns_catalog(route: &Provider) -> bool {
    project(route).is_ok_and(|projection| row_catalog_pointer(&projection.top).is_some())
}

/// The `settings_config` after removing the model catalog pointer specified in the route
/// provider's row; `None` when the row has none.
pub(crate) fn settings_without_row_catalog(route: &Provider) -> Option<Value> {
    let text = without_row_catalog(route.settings_config.get("config")?.as_str()?)?;
    let mut settings = route.settings_config.clone();
    settings
        .as_object_mut()?
        .insert("config".to_string(), Value::String(text));
    Some(settings)
}

/// Global keys not written into `config.toml` when Stack models are published: Codex uses them to
/// override every row in the catalog.
const STACK_SUNK_WINDOW_KEYS: &[&str] = &["model_context_window", "model_auto_compact_token_limit"];

/// Subagent model and reasoning effort in `[agents]` (the first two items of
/// `floor::CODEX_FLOOR_NESTED`).
fn is_subagent_key(path: &[String]) -> bool {
    path.first().is_some_and(|table| table == "agents")
}

/// The merged catalog when Stack models are published (the route provider's rows first, Stack ones
/// after); `None` when there are no Stack models to publish, or they cannot be published this
/// time, and the catalog is computed by the original rules.
fn stack_catalog(
    route: &Provider,
    projection: &CodexProjection,
    stack: &[Member],
    prepared: &Prepared,
) -> Result<Option<serde_json::Value>, AppError> {
    if stack.is_empty() {
        return Ok(None);
    }
    // The route provider's row specifies its own managed catalog file: Codex reads only that file
    // and nothing can be merged into it (the UI shows a hint via `route_owns_catalog`).
    if row_catalog_pointer(&projection.top).is_some() {
        log::warn!(
            "Codex 路由供应商 {} 使用自己的模型目录文件，Stack 模型不发布",
            route.id
        );
        return Ok(None);
    }
    let route_text = projection.catalog_input_text();
    let route_row = if is_official(route) {
        // After writing a catalog, Codex only recognizes models in the file: when official rows
        // cannot be obtained, a catalog with only Stack models must not be written.
        match prepared.native.as_ref().and_then(NativeRows::rows) {
            Some(rows) => CodexStackRoute::Official {
                native: rows.to_vec(),
                config_text: &route_text,
            },
            None => {
                if prepared.native.is_some() {
                    log::warn!("读取不到 Codex 模型列表，Stack 模型暂不发布");
                }
                return Ok(None);
            }
        }
    } else {
        CodexStackRoute::ThirdParty(CodexCatalogRow {
            settings: &route.settings_config,
            config_text: &route_text,
            profile: crate::proxy::providers::resolve_codex_catalog_tool_profile(route),
        })
    };

    // A broken config of one provider (e.g. a row from cloud sync that does not parse) only skips
    // that provider: erroring would make all Codex writes fail, including entering/leaving the
    // proxy, changing route and attaching at startup.
    let inputs: Vec<_> = stack
        .iter()
        .filter_map(|member| match project(&member.provider) {
            Ok(projection) => Some((
                member,
                projection.catalog_input_text(),
                crate::proxy::providers::resolve_codex_catalog_tool_profile(&member.provider),
            )),
            Err(error) => {
                log::warn!(
                    "Stack 模型「{}」的配置有问题，这次不发布它: {error}",
                    member.provider.name
                );
                None
            }
        })
        .collect();
    let members: Vec<CodexStackCatalogMember<'_>> = inputs
        .iter()
        .map(|(member, config_text, profile)| CodexStackCatalogMember {
            key: &member.key,
            provider_name: &member.provider.name,
            row: CodexCatalogRow {
                settings: &member.provider.settings_config,
                config_text,
                profile: *profile,
            },
        })
        .collect();
    plan_codex_stack_catalog(
        route_row,
        &members,
        crate::settings::codex_stack_classic_subagents(),
    )
    .map(Some)
}

fn table_text(table: &Table) -> String {
    let mut table = table.clone();
    table.remove("requires_openai_auth");
    let mut doc = toml_edit::DocumentMut::new();
    doc.insert("t", Item::Table(table));
    doc.to_string()
}

/// Proxy contract: all the requirements of the route provider on the client side. If the digest is
/// the same, changing route neither reads nor writes client files. `requires_openai_auth` follows
/// the on-disk login and is not part of the contract; whose login the official route needs (a
/// managed account, or `official_login`: the account in the row of an official card with no bound
/// managed account) is part of it.
fn contract_of(
    target: &Target<'_>,
    config: &CodexConfigPatch,
    catalog: Option<&[u8]>,
    prepared: &Prepared,
    official_login: Option<&str>,
) -> Contract {
    let base_url = match target {
        Target::Proxy { base_url, .. } => *base_url,
        Target::Direct(_) => "",
    };
    let (selector, table) = match &config.route {
        RouteWrite::Custom(table) => (ROUTE_ID, table_text(table)),
        RouteWrite::OfficialProxy {
            base_url,
            unified: true,
        } => (
            ROUTE_ID,
            table_text(&official_mirror_table(Some(base_url), false)),
        ),
        // Do not write routing selection; the redirect is written at the top level (the address
        // is already in `url`).
        RouteWrite::OfficialProxy { unified: false, .. } => ("", "openai_base_url".to_string()),
        _ => ("", String::new()),
    };
    let pairs = |entries: &[(String, TomlValue)]| -> Vec<Value> {
        let mut pairs: Vec<Value> = entries
            .iter()
            .map(|(key, value)| serde_json::json!([key, value_text(value)]))
            .collect();
        pairs.sort_by_key(|pair| pair[0].as_str().unwrap_or_default().to_string());
        pairs
    };
    let nested: Vec<Value> = config
        .nested
        .iter()
        .map(|(path, value)| serde_json::json!([path.join("."), value_text(value)]))
        .collect();
    let parts = serde_json::json!({
        "app": "codex",
        "version": CONTRACT_VERSION,
        "url": base_url,
        "top": pairs(&config.top),
        "nested": nested,
        "exclusive": pairs(&config.exclusive),
        "selector": selector,
        "table": table,
        "catalog": digest(catalog),
        "managed": prepared.target_login.as_ref().map(|(account, _)| account),
        "login": official_login,
    });
    let key = digest(Some(
        &serde_json::to_vec(&parts).expect("contract parts serialize"),
    ))
    .expect("digest");
    Contract {
        version: CONTRACT_VERSION,
        key,
        exclusive: config
            .exclusive
            .iter()
            .map(|(key, value)| (key.clone(), Value::String(value_text(value))))
            .collect(),
    }
}

/// The login stash that was read.
struct LoadedStash {
    stash: LoginStash,
    pre: Option<Vec<u8>>,
    /// The file exists but cannot be parsed (truncated, half copy): it may still contain logins,
    /// so it must not be overwritten. Use it as empty, and stop if this run needs to store a login
    /// into it.
    unreadable: Option<String>,
}

/// Reads the login stash. `live` is the current `auth.json`: used when upgrading an older version
/// of the stash (see `LoginStash::loaded`).
fn load_stash(store: &DeviceStore, official_logins: &[Value], live: Option<&Value>) -> LoadedStash {
    let path = store.file(STASH_FILENAME);
    let pre = read_current(&path).ok().flatten();
    let (stash, unreadable) = match pre.as_deref().map(serde_json::from_slice::<LoginStash>) {
        Some(Ok(stash)) => (stash.loaded(official_logins, live), None),
        Some(Err(err)) => {
            log::warn!("Codex 登录暂存 {} 无法解析: {err}", path.display());
            (
                LoginStash {
                    initialized: true,
                    ..LoginStash::default()
                },
                Some(err.to_string()),
            )
        }
        None => (LoginStash::seeded_from_rows(official_logins), None),
    };
    LoadedStash {
        stash,
        pre,
        unreadable,
    }
}

fn guarded(pre: Option<&[u8]>, then: WholeFile) -> Guarded {
    Guarded {
        expected_pre: digest(pre),
        then,
    }
}

/// Performs one Codex write: takes the write lock, decides what happens to `auth.json`, commits it
/// together with `config.toml`, the model catalog, the managed account marker and the login stash,
/// and finally settles `pending` (pointer, mode state).
pub(crate) fn run(
    db: &Database,
    op: &str,
    planned: Planned,
    prepared: &Prepared,
    pending: PendingTarget,
) -> Result<OperationReport, AppError> {
    run_with_edits(db, op, planned, prepared, pending, None)
}

/// Same as [`run`], and additionally applies the editor's changes to global settings in the same
/// `config.toml` write.
pub(crate) fn run_with_edits(
    db: &Database,
    op: &str,
    planned: Planned,
    prepared: &Prepared,
    pending: PendingTarget,
    edits: Option<&super::editor_toml::TomlEdits>,
) -> Result<OperationReport, AppError> {
    // First complete the previous operation, then read auth.json and the login stash: completing
    // it rewrites them, and writing based on content read before completion would be taken as an
    // external modification; `owner` was also determined by the caller from the pointer before
    // completion.
    let write = AppWrite::begin(db, app())?;
    let store = &write.store;

    // Managed account being switched away from: if the CLI refreshed again after adoption, stop,
    // to avoid deleting the new token.
    if let Some((account, outgoing)) = &prepared.outgoing {
        outgoing.ensure_unchanged(account)?;
    }

    // auth.json cannot be read (e.g. replaced by a directory): do not touch it, write the rest as
    // usual.
    let auth_path = get_codex_auth_path();
    let (auth_pre, auth_readable) = match read_current(&auth_path) {
        Ok(pre) => (pre, true),
        Err(err) => {
            log::warn!("读取 Codex auth.json 失败，这次不改动它: {err}");
            (None, false)
        }
    };
    let live_auth = auth_pre
        .as_deref()
        .map(|bytes| serde_json::from_slice::<Value>(bytes).unwrap_or(Value::Null));
    let live_is_managed = live_is_managed(prepared, live_auth.as_ref());
    let outgoing_missing = prepared
        .outgoing
        .as_ref()
        .is_some_and(|(_, guard)| matches!(guard, CodexLiveAuthSwitchGuard::MissingAccount));

    let LoadedStash {
        stash,
        pre: stash_pre,
        unreadable: stash_unreadable,
    } = load_stash(store, &planned.official_logins, live_auth.as_ref());
    let preserve = crate::settings::preserve_codex_official_auth_on_switch();
    let auth_plan = codex_login::plan(AuthInput {
        live: live_auth.as_ref(),
        live_is_managed,
        third_party_keys: &planned.retired_keys,
        leaving_official: planned.leaving_official.as_ref(),
        target: auth_target(&planned.auth),
        stash,
    });
    let config_text = read_config_text();
    // The official rows in the catalog were taken from the login predicted before taking the
    // lock: if the actual target login changed (Codex happened to log in again, or settle
    // completed the previous operation), stop and write nothing. Another source cannot be
    // substituted: the catalog is already part of the contract. The keychain uses the read made
    // after getting the official rows (see `prepare_official_rows`); it is not read inside the
    // lock.
    if let Some(expected) = &planned.native_identity {
        let keychain = || {
            prepared
                .keychain
                .clone()
                .unwrap_or(CodexKeychainLogin::Unknown)
        };
        let actual = login_after(&auth_plan, live_auth.as_ref(), &config_text, keychain)
            .and_then(|auth| OfficialLogin::of(&auth).ok())
            .map(|login| login.identity);
        if actual.as_deref() != Some(expected.as_str()) {
            return Err(AppError::localized(
                "codex.official_models_login_changed",
                "Codex 的登录在这次操作期间变了，官方模型列表对不上新的登录。本次没有写入任何文件，请重试",
                "The Codex login changed during this operation, so the official model list no longer matches it. Nothing was written; please try again",
            ));
        }
    }
    // A broken stash is only read as empty; when a login needs to be stored into it (the login in
    // `auth.json` is about to be deleted or replaced), writing anyway would overwrite the logins
    // already in it, so stop.
    if let (Some(err), Some(_)) = (&stash_unreadable, &auth_plan.stash) {
        let path = store.file(STASH_FILENAME);
        return Err(AppError::localized(
            "codex.login_stash_unreadable",
            format!(
                "Codex 登录暂存 {} 无法解析（{err}）。这次切换要把 auth.json 里的登录存进去，照写会覆盖暂存里原有的登录。请修复或移走这个文件后重试。本次没有写入任何文件",
                path.display()
            ),
            format!(
                "The Codex login stash {} cannot be parsed ({err}). This switch needs to save the login from auth.json into it, and writing it would overwrite the logins it already holds. Repair or move the file away and try again. Nothing was written",
                path.display()
            ),
        ));
    }

    // Where Codex stores the login is decided by `cli_auth_credentials_store`: when stored only
    // in auth.json, look at it; when in the system keychain (keyring, auto) or unrecognized, the
    // login cannot be seen, so direct follows the keep-login switch and proxy treats it as "do
    // not touch the login"; ephemeral never persists and is treated as not logged in.
    let login = match codex_config_auth_store_mode(&config_text) {
        CodexAuthStoreMode::File => auth_plan.login_on_disk,
        CodexAuthStoreMode::Ephemeral => false,
        CodexAuthStoreMode::Keyring | CodexAuthStoreMode::Auto | CodexAuthStoreMode::Unknown => {
            !matches!(planned.auth, AuthGoal::ThirdParty) || preserve
        }
    };
    let mut config = planned.config;
    if let (Some(kind), RouteWrite::Custom(table)) = (planned.stamp, &mut config.route) {
        if matches!(kind, RouteAuth::Bearer | RouteAuth::EnvKey) {
            table.insert(
                "requires_openai_auth",
                toml_edit::value(requires_openai_auth(kind, login)),
            );
        }
    }

    let auth_patch = auth_plan
        .auth
        .clone()
        .filter(|_| auth_readable)
        .map(|auth| {
            let then = match auth {
                Some(auth) => sorted_json_bytes(&auth).map(WholeFile::Write),
                None => Ok(WholeFile::Delete),
            };
            then.map(|then| guarded(auth_pre.as_deref(), then))
        });
    let auth_patch = auth_patch.transpose()?;

    let marker_path = get_codex_managed_oauth_live_auth_marker_path();
    let marker_pre = read_current(&marker_path)?;
    let marker_patch = match (&prepared.target_login, &auth_plan.auth) {
        (Some((account, login)), Some(Some(written))) if written == login => {
            codex_managed_oauth_marker_bytes(login, account)?
                .map(|bytes| guarded(marker_pre.as_deref(), WholeFile::Write(bytes)))
        }
        _ if marker_pre.is_some()
            && ((live_is_managed && auth_plan.auth == Some(None)) || outgoing_missing) =>
        {
            Some(guarded(marker_pre.as_deref(), WholeFile::Delete))
        }
        _ => None,
    };

    let stash_patch = auth_plan
        .stash
        .as_ref()
        .map(|stash| {
            serde_json::to_vec_pretty(stash)
                .map(|bytes| guarded(stash_pre.as_deref(), WholeFile::Write(bytes)))
                .map_err(|e| AppError::Message(format!("序列化 Codex 登录暂存失败: {e}")))
        })
        .transpose()?;
    let catalog_patch = planned.catalog.map(WholeFile::Write);
    // First apply the editor's global changes (if any), then swap the key fields.
    let mut config_steps: Vec<&dyn TomlDocPatch> = Vec::new();
    if let Some(edits) = edits {
        config_steps.push(edits);
    }
    config_steps.push(&config);
    let config_patch = TomlSteps(config_steps);

    let mut changes: Vec<FileChange<'_>> = Vec::new();
    // auth.json goes first: if the Codex CLI happens to refresh the login at this moment, stop
    // before publishing any file.
    if let Some(patch) = &auth_patch {
        changes.push(FileChange {
            file: LiveFile::private(&auth_path),
            patch: patch as &dyn LivePatch,
        });
    }
    changes.push(FileChange {
        file: LiveFile::private(get_codex_config_path()),
        patch: &config_patch,
    });
    if let Some(patch) = &catalog_patch {
        changes.push(FileChange {
            file: LiveFile::shared(get_codex_model_catalog_path()),
            patch,
        });
    }
    if let Some(patch) = &marker_patch {
        changes.push(FileChange {
            file: LiveFile::private(&marker_path),
            patch,
        });
    }
    if let Some(patch) = &stash_patch {
        changes.push(FileChange {
            file: LiveFile::private(store.file(STASH_FILENAME)),
            patch,
        });
    }

    let report = write.run(op, &changes, pending);
    // Record the catalog a newly started Codex will read according to the actual content on disk:
    // on failure, part of it may already have been published.
    super::codex_client_catalog::observe(store);
    report
}

/// Direct write: `prepare` → `plan` → `run`.
pub(crate) fn write_direct(
    db: &Database,
    manager: &Arc<CodexOAuthManager>,
    op: &str,
    owner: Owner<'_>,
    target: Option<&Provider>,
    pending: PendingTarget,
) -> Result<OperationReport, AppError> {
    let target = Target::Direct(target);
    let prepared = prepare(manager, &owner, &target)?;
    let planned = plan(db, &owner, &target, &prepared)?;
    run(db, op, planned, &prepared, pending)
}

/// Validates only, writes nothing: used before switching to block targets that would be rejected
/// (when the row has a problem, the pointer must not move first).
pub(crate) fn preflight(db: &Database, provider: &Provider) -> Result<(), AppError> {
    let target = Target::Direct(Some(provider));
    plan(db, &Owner::None, &target, &Prepared::default()).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::is_proxy_base_url;

    #[test]
    fn the_proxy_base_url_matches_the_listen_address() {
        assert!(is_proxy_base_url(
            "http://127.0.0.1:15721/v1",
            "127.0.0.1",
            15721
        ));
        assert!(is_proxy_base_url(
            "http://127.0.0.1:15721/v1",
            "0.0.0.0",
            15721
        ));
        assert!(!is_proxy_base_url(
            "http://127.0.0.1:10531/v1",
            "127.0.0.1",
            15721
        ));
        assert!(is_proxy_base_url("http://[::1]:15721/v1", "::", 15721));
        // Port 0: system-assigned port, only the host and path are checked.
        assert!(is_proxy_base_url(
            "http://127.0.0.1:54321/v1",
            "127.0.0.1",
            0
        ));
        assert!(!is_proxy_base_url("http://127.0.0.1:/v1", "127.0.0.1", 0));
        assert!(!is_proxy_base_url(
            "http://127.0.0.1:54321/v2",
            "127.0.0.1",
            0
        ));
        assert!(!is_proxy_base_url(
            "http://10.0.0.1:54321/v1",
            "127.0.0.1",
            0
        ));
    }
}
