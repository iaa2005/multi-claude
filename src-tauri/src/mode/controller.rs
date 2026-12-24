//! Dual-mode controller: entering, exiting, detaching, attaching the proxy, and changing the route
//! within the proxy.
//!
//! Each proxyable app has exactly one persisted mode (`live-state.json`, local to the device).
//! Every operation is a projection of "DB + mode state → client files", can be run repeatedly, and
//! none depends on a snapshot:
//!
//! | Operation | Client files | Mode state |
//! |---|---|---|
//! | Enter | write the proxy contract (of the routed provider) | proxy, attached, contract recorded; if the route has no value, initialize it from the direct pointer |
//! | Exit | write back the provider of the direct pointer | direct; route kept |
//! | Detach (quitting MultiClaude) | same as exit | mode and route unchanged, not attached |
//! | Attach (startup) | write the proxy contract according to the saved route | attached |
//! | Change route | untouched if the contract didn't change; otherwise rewrite the client first | route, contract |
//!
//! The client files of all four apps are written through the write engine, changing only key
//! fields (and exclusive fields); files and mode state are committed in the same operation, and
//! after a crash they are rolled forward from pending. There is no backfill before entering the
//! proxy: the row of the direct provider does not change just because of entering and leaving the
//! proxy.
//!
//! The caller holds this app's proxy switch lock (`ProxyService::lock_switch_for_app`); the write
//! engine's app write lock is taken further inside, and the two locks are never nested in the
//! reverse order.

use serde_json::{json, Value};
use tokio::sync::OwnedMutexGuard;

use crate::app_config::AppType;
use crate::error::AppError;
use crate::live::engine::DeviceStore;
use crate::live::project::claude::{
    direct_patch, proxy_projection, ClaudeProjection, ProxyAuth, StackRoleModel,
    PROXY_TOKEN_PLACEHOLDER,
};
use crate::live::project::gemini::GeminiProjection;
use crate::live::project::grok::GrokProjection;
use crate::provider::{Provider, ONE_M_WINDOW};
use crate::services::provider::codex_client_catalog;
use crate::services::provider::codex_direct::{self, Owner};
use crate::services::provider::codex_official_models;
use crate::services::provider::{claude_direct, gemini_direct, grok_direct};
use crate::store::AppState;

use super::contract;
use super::current::{self, Purpose};
use super::operation;
use super::stack::{self, StackModel, StackView};
use super::state::{op, Contract, Mode, ModeState, PendingTarget, StackState};

/// Apps that support proxy mode.
pub const PROXY_APPS: [AppType; 6] = [
    AppType::Claude,
    AppType::ClaudeDesktop,
    AppType::ClaudeScience,
    AppType::Codex,
    AppType::Gemini,
    AppType::GrokBuild,
];

fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn provider(state: &AppState, app: &AppType, id: &str) -> Result<Option<Provider>, String> {
    state.db.get_provider_by_id(id, app.as_str()).map_err(err)
}

fn direct_provider(state: &AppState, app: &AppType) -> Result<Option<Provider>, String> {
    current::direct_provider(&state.db, app).map_err(err)
}

fn route_provider(
    state: &AppState,
    app: &AppType,
    mode: &ModeState,
) -> Result<Option<Provider>, String> {
    match mode.proxy_route.as_deref() {
        Some(id) => provider(state, app, id),
        None => Ok(None),
    }
}

/// The routed provider and the mode state that was read, when in proxy mode and attached;
/// otherwise `None`.
fn attached_route(
    state: &AppState,
    app: &AppType,
) -> Result<Option<(ModeState, Provider)>, String> {
    let mode = current::mode_state(app);
    if !mode.is_proxy() || !mode.attached {
        return Ok(None);
    }
    Ok(route_provider(state, app, &mode)?.map(|route| (mode, route)))
}

/// Whom the client files currently correspond to.
enum LiveNow {
    /// Direct projection (or nothing has ever been written).
    Direct(Option<Provider>),
    /// Proxy contract; `route` is the routed provider at the time the contract was written.
    Proxy {
        contract: Option<Contract>,
        route: Option<Provider>,
    },
}

impl LiveNow {
    fn of(state: &AppState, app: &AppType, mode: &ModeState) -> Result<Self, String> {
        if mode.attached {
            // State left by an old-version takeover has no route record; the route at that time
            // was the direct pointer.
            let route = match route_provider(state, app, mode)? {
                Some(route) => Some(route),
                None => direct_provider(state, app)?,
            };
            Ok(Self::Proxy {
                contract: mode.contract.clone(),
                route,
            })
        } else {
            Ok(Self::Direct(direct_provider(state, app)?))
        }
    }

    /// The provider that brought in the exclusive fields currently in live.
    fn claude_exclusive_owner(&self) -> Option<ClaudeProjection> {
        match self {
            Self::Direct(provider) => provider
                .as_ref()
                .map(|provider| ClaudeProjection::of(&provider.settings_config)),
            Self::Proxy {
                contract: Some(contract),
                ..
            } => Some(ClaudeProjection {
                exclusive: contract.exclusive.clone(),
                ..ClaudeProjection::default()
            }),
            Self::Proxy {
                contract: None,
                route,
            } => route
                .as_ref()
                .map(|provider| ClaudeProjection::of(&provider.settings_config)),
        }
    }

    /// The client files currently are exactly this contract (same `key`).
    fn has_contract(&self, key: &str) -> bool {
        matches!(self, Self::Proxy { contract: Some(contract), .. } if contract.key == key)
    }

    /// Which direct provider live was last written by (Grok uses this to infer which table to
    /// delete when there is no write record).
    fn direct_owner(&self) -> Option<&Provider> {
        match self {
            Self::Direct(provider) => provider.as_ref(),
            Self::Proxy { .. } => None,
        }
    }

    /// Who wrote Codex's live as it is now.
    fn codex_owner(&self) -> Owner<'_> {
        match self {
            Self::Direct(provider) => provider.as_ref().map_or(Owner::None, Owner::Provider),
            Self::Proxy {
                contract: Some(contract),
                route,
            } => Owner::Contract {
                contract,
                route: route.as_ref(),
            },
            Self::Proxy {
                contract: None,
                route,
            } => route.as_ref().map_or(Owner::None, Owner::Provider),
        }
    }
}

fn claude_proxy_auth(provider: &Provider) -> ProxyAuth {
    if provider.uses_managed_account_auth() {
        ProxyAuth::Managed {
            auth_token: !provider.is_github_copilot() || !provider.claude_uses_api_key_field(),
        }
    } else {
        ProxyAuth::FollowRow
    }
}

/// `stack` is the published Stack models; `stack_default` is the model the four tier aliases point
/// to (in Stack mode, the first one in the default provider's list, see
/// [`stack::claude_route_default`]; `None` in routing mode). `others` is the members publishing
/// the remaining models; their compatibility switches are merged into the contract according to
/// [`with_member_switches`].
fn claude_contract(
    route: &Provider,
    proxy_url: &str,
    stack: &[StackModel],
    stack_default: Option<&StackModel>,
    others: &[&Provider],
) -> (ClaudeProjection, Contract) {
    let mut projection = proxy_projection(
        &ClaudeProjection::of(&route.settings_config),
        proxy_url,
        claude_proxy_auth(route),
        stack_default.map(|model| StackRoleModel {
            id: &model.id,
            name: &model.name,
        }),
    );
    with_stack_models(&mut projection, stack);
    if !stack.is_empty() {
        let others: Vec<_> = others
            .iter()
            .map(|provider| ClaudeProjection::of(&provider.settings_config).exclusive)
            .collect();
        with_member_switches(&mut projection.exclusive, &others);
    }
    let contract = contract::claude(&projection);
    (projection, contract)
}

const CLAUDE_MAX_CONTEXT_ENV: &str = "CLAUDE_CODE_MAX_CONTEXT_TOKENS";

/// Configuration of the `/model` picker (a top-level key field). `replaceBuiltInOptions` leaves
/// the picker with only Default and the rows listed here: the built-in Opus / Sonnet / Haiku rows
/// all point to the default provider's models, so keeping them would just duplicate rows and also
/// deduplicate away that model's own row. The four tier aliases still have to be written, since
/// Default, `--model opus` and subagents rely on them.
const CLAUDE_MODEL_PICKER: &str = "modelPicker";

/// When Stack models are published: `/model` is replaced with the Stack model list;
/// `CLAUDE_CODE_MAX_CONTEXT_TOKENS` is decided by the Stack models instead ([`stack_window`]). The
/// four tier aliases are also written as Stack ids and are likewise bound by MAX. Without
/// published Stack models the contract is byte-for-byte the same as before.
fn with_stack_models(projection: &mut ClaudeProjection, stack: &[StackModel]) {
    if stack.is_empty() {
        return;
    }
    let options: Vec<Value> = stack
        .iter()
        .map(|model| {
            json!({
                "model": model.id,
                "label": model.display_name,
                "description": model.description,
            })
        })
        .collect();
    projection.top.insert(
        CLAUDE_MODEL_PICKER.to_string(),
        json!({ "replaceBuiltInOptions": true, "options": options }),
    );
    projection.exclusive.shift_remove(CLAUDE_MAX_CONTEXT_ENV);
    if let Some(window) = stack_window(stack) {
        projection.exclusive.insert(
            CLAUDE_MAX_CONTEXT_ENV.to_string(),
            Value::String(window.to_string()),
        );
    }
}

/// The `CLAUDE_CODE_MAX_CONTEXT_TOKENS` written in Stack mode. Claude Code has only this one
/// global window:
/// - a value below 1M only governs models without `[1M]`; marked ones still count as 1M;
/// - a value above 1M applies to all Stack ids (marked or not); models with a smaller window are
///   treated as large, and on reaching the limit they error out instead of compacting.
///
/// So take the smallest window of all models: a value above 1M is written only when every model
/// exceeds 1M. When all are exactly 1M nothing needs writing; nothing is written either when the
/// smallest is 200K because it was left blank and computed by default.
fn stack_window(stack: &[StackModel]) -> Option<u64> {
    let window = stack.iter().map(|model| model.window).min()?;
    let marker_is_enough = window == ONE_M_WINDOW && stack.iter().all(|model| model.one_m);
    let guessed = window == stack::CLAUDE_DEFAULT_WINDOW
        && !stack
            .iter()
            .any(|model| model.declared && model.window == window);
    (!marker_is_enough && !guessed).then_some(window)
}

/// A compatibility switch that turns a feature off: if any provider needs it off, the contract
/// turns it off (the value is taken from the first one that needs it off). Leaving on a feature
/// the upstream doesn't support makes every request to that provider error, whereas turning it off
/// only costs the others one feature.
const CLAUDE_STACK_ANY_MEMBER_SWITCHES: &[&str] = &[
    "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
    "CLAUDE_CODE_DISABLE_ARTIFACT",
    "CLAUDE_CODE_AUTO_MODE_SERVER",
];

/// A compatibility switch that turns a feature on: it is on only if every provider has it on, and
/// removed if any one doesn't.
const CLAUDE_STACK_ALL_MEMBER_SWITCHES: &[&str] = &[
    "ENABLE_TOOL_SEARCH",
    "CLAUDE_CODE_ALWAYS_ENABLE_EFFORT",
    "CLAUDE_CODE_ENABLE_FINE_GRAINED_TOOL_STREAMING",
];

/// Read an environment variable as a switch: `1` / `true` / `yes` / `on` mean on, `0` / `false` /
/// `no` / `off` / empty mean off.
fn env_switch_on(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(on) => Some(*on),
        Value::Number(number) => number.as_f64().map(|n| n != 0.0),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" | "" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// This provider wants the side that disables the feature: `CLAUDE_CODE_AUTO_MODE_SERVER` set to
/// off, the other switches set to on.
fn asks_to_turn_off(key: &str, value: &Value) -> bool {
    let on = env_switch_on(value);
    if key == "CLAUDE_CODE_AUTO_MODE_SERVER" {
        on == Some(false)
    } else {
        on == Some(true)
    }
}

/// Compatibility switches of the remaining members in Stack mode. Claude Code has only one
/// `settings.json`; these switches take effect when the client sends a request and the proxy
/// cannot make up for them, so if only the default provider's were written, selecting another
/// provider's model would go out with features that provider doesn't support. Merge according to
/// the nature of the switch ([`CLAUDE_STACK_ANY_MEMBER_SWITCHES`],
/// [`CLAUDE_STACK_ALL_MEMBER_SWITCHES`]); things like `CLAUDE_CODE_EXTRA_BODY`, disabling thinking
/// and the window ones still follow only the default provider (the window is decided by the Stack
/// models).
fn with_member_switches(
    exclusive: &mut serde_json::Map<String, Value>,
    others: &[serde_json::Map<String, Value>],
) {
    if others.is_empty() {
        return;
    }
    for key in CLAUDE_STACK_ANY_MEMBER_SWITCHES {
        if exclusive
            .get(*key)
            .is_some_and(|value| asks_to_turn_off(key, value))
        {
            continue;
        }
        if let Some(value) = others
            .iter()
            .filter_map(|member| member.get(*key))
            .find(|value| asks_to_turn_off(key, value))
        {
            exclusive.insert(key.to_string(), value.clone());
        }
    }
    for key in CLAUDE_STACK_ALL_MEMBER_SWITCHES {
        let everyone_on = others
            .iter()
            .all(|member| member.get(*key).and_then(env_switch_on).unwrap_or(false));
        if !everyone_on {
            exclusive.shift_remove(*key);
        }
    }
}

/// This app's settled Stack member list.
pub(crate) fn settled_stack(app: &AppType) -> Result<StackState, String> {
    super::state::stack(&DeviceStore::for_device(), app.as_str()).map_err(err)
}

/// The mode name in logs.
fn mode_label(proxy: bool, stack: bool) -> &'static str {
    match (proxy, stack) {
        (false, _) => "直连",
        (true, false) => "路由",
        (true, true) => "聚合",
    }
}

/// Whether client files were written, for the log.
fn rewrite_label(rewritten: bool) -> &'static str {
    if rewritten {
        "已重写"
    } else {
        "没变，未重写"
    }
}

/// Members that publish Stack models (see [`stack::published_members`]).
fn published_members(
    state: &AppState,
    app: &AppType,
    stack: &StackState,
    route: &Provider,
) -> Result<Vec<stack::Member>, String> {
    stack::published_members(&state.db, app, stack, Some(route.id.as_str())).map_err(err)
}

/// Only settle the state without touching client files (changing the route while not attached,
/// recording a new route after failover, etc.).
fn commit_state(state: &AppState, app: &AppType, target: &PendingTarget) -> Result<(), String> {
    operation::commit_target(&state.db, &DeviceStore::for_device(), app.as_str(), target)
        .map_err(err)
}

/// Write the proxy contract. The `contract` of `target` is filled in here. When the contract
/// didn't change, the client files are not touched (returns false); attaching (at startup) always
/// rewrites: it also checks that the routed provider is still usable (for example the managed
/// account still exists) and fixes drift in the client files from the time MultiClaude wasn't
/// running.
///
/// `next_stack` is the Stack member list after this operation: it takes part in the contract
/// computation and is settled with the same operation (`PendingTarget::stack`); `None` computes
/// with the settled list.
async fn write_proxy(
    state: &AppState,
    app: &AppType,
    op_name: &str,
    route: &Provider,
    live_now: &LiveNow,
    mut target: ModeState,
    next_stack: Option<StackState>,
) -> Result<bool, String> {
    let (proxy_url, codex_base_url) = state.proxy_service.build_proxy_urls().await?;
    // When switching to MultiClaude's catalog the contract may not have changed (the pointer is
    // only in live), and it must be rewritten all the same.
    let force = op_name == op::ATTACH || op_name == op::CATALOG;
    let stack = match &next_stack {
        Some(next) => next.clone(),
        None => settled_stack(app)?,
    };
    // After each app fills `contract` into `target`, the mode state and the new member list are
    // settled together.
    let pending = |target: ModeState| PendingTarget {
        state: Some(target),
        stack: next_stack.clone(),
        ..PendingTarget::default()
    };
    let unchanged = match app {
        AppType::Claude => {
            let members = published_members(state, app, &stack, route)?;
            let published = stack::claude_published(&members);
            let stack_default = stack::claude_route_default(&members);
            let others: Vec<&Provider> = members
                .iter()
                .filter(|member| !member.route)
                .map(|member| &member.provider)
                .collect();
            let (projection, contract) = claude_contract(
                route,
                &proxy_url,
                &published,
                stack_default.as_ref(),
                &others,
            );
            let unchanged = !force && live_now.has_contract(&contract.key);
            let patch = direct_patch(live_now.claude_exclusive_owner().as_ref(), &projection);
            target.contract = Some(contract);
            claude_direct::run(
                &state.db,
                op_name,
                (!unchanged).then_some(&patch),
                pending(target),
            )
            .map_err(err)?;
            unchanged
        }
        AppType::Gemini => {
            let projection = GeminiProjection::proxy_contract(
                &GeminiProjection::of(&route.settings_config, false),
                &proxy_url,
                PROXY_TOKEN_PLACEHOLDER,
            );
            let contract = contract::gemini(&projection);
            let unchanged = !force && live_now.has_contract(&contract.key);
            target.contract = Some(contract);
            gemini_direct::run(
                &state.db,
                op_name,
                (!unchanged).then_some(&projection),
                pending(target),
            )
            .map_err(err)?;
            unchanged
        }
        AppType::Codex => {
            let owner = live_now.codex_owner();
            let members = published_members(state, app, &stack, route)?;
            let spec = codex_direct::Target::Proxy {
                route,
                base_url: &codex_base_url,
                stack: &members,
            };
            let mut prepared =
                codex_direct::prepare(&state.codex_oauth_manager, &owner, &spec).map_err(err)?;
            codex_direct::prepare_official_rows(&state.db, &owner, &spec, &mut prepared)
                .await
                .map_err(err)?;
            let planned = codex_direct::plan(&state.db, &owner, &spec, &prepared).map_err(err)?;
            let unchanged = !force && live_now.has_contract(&planned.contract.key);
            target.contract = Some(planned.contract.clone());
            let pending = pending(target);
            if unchanged {
                commit_state(state, app, &pending)?;
            } else {
                codex_direct::run(&state.db, op_name, planned, &prepared, pending).map_err(err)?;
            }
            unchanged
        }
        AppType::GrokBuild => {
            let base_url = format!("{}/grokbuild/v1", proxy_url.trim_end_matches('/'));
            let projection = GrokProjection::proxy_contract(
                &grok_direct::projection(route).map_err(err)?,
                &base_url,
                PROXY_TOKEN_PLACEHOLDER,
            )
            .map_err(err)?;
            let contract = contract::grok(&projection);
            let unchanged = !force && live_now.has_contract(&contract.key);
            target.contract = Some(contract);
            grok_direct::run(
                &state.db,
                op_name,
                live_now.direct_owner(),
                (!unchanged).then_some(&projection),
                pending(target),
            )
            .map_err(err)?;
            unchanged
        }
        AppType::ClaudeDesktop => {
            // Aggregation: the profile has no inferenceModels, and the model table is given
            // dynamically by /v1/models, so added or removed members show up in the model picker
            // immediately without restarting Desktop. Routing: write that provider's model table.
            if stack.enabled {
                crate::claude_desktop_config::apply_aggregated(&state.db).map_err(err)?;
            } else {
                crate::claude_desktop_config::apply_provider(&state.db, route).map_err(err)?;
            }
            commit_state(state, app, &pending(target))?;
            false
        }
        AppType::ClaudeScience => {
            // Science has no file to patch: the contract is the daemon's
            // environment. The key includes the route so a route change
            // restarts it, while an unchanged route (a switch that only
            // re-states it) does not.
            if crate::claude_science::is_official(route) {
                return Err(
                    "Claude Science Official uses the claude.ai sign-in and cannot be a gateway route; pick a provider with an endpoint".into(),
                );
            }
            let token = crate::claude_desktop_config::get_or_create_gateway_token(&state.db)
                .map_err(err)?;
            let gateway = crate::claude_science::ScienceGateway::via_gateway(&proxy_url, &token)
                .map_err(err)?;
            // Science reads /v1/models when the daemon starts, so entering or
            // leaving aggregation restarts it like a route change does.
            let key = if stack.enabled {
                format!("claude-science:stack:{}", route.id)
            } else {
                format!("claude-science:proxy:{}", route.id)
            };
            let unchanged = !force && live_now.has_contract(&key);
            target.contract = Some(Contract {
                version: 1,
                key,
                exclusive: Default::default(),
            });
            if !unchanged {
                let profile = if stack.enabled { "stack" } else { "route" };
                crate::claude_science::apply_with_profile(&gateway, profile).map_err(err)?;
            }
            commit_state(state, app, &pending(target))?;
            unchanged
        }
        _ => return Err(format!("{} 不支持本地路由", app.as_str())),
    };
    Ok(!unchanged)
}

/// Write back the direct projection (the provider of the direct pointer).
fn write_direct(
    state: &AppState,
    app: &AppType,
    op_name: &str,
    live_now: &LiveNow,
    target: ModeState,
) -> Result<(), String> {
    let direct = direct_provider(state, app)?;
    let pending_target = PendingTarget::mode(target);
    let attached = matches!(live_now, LiveNow::Proxy { .. });
    match app {
        AppType::Claude => {
            let empty = ClaudeProjection::default();
            let projection = usable_direct(app, direct.as_ref())
                .map(|provider| ClaudeProjection::of(&provider.settings_config));
            let patch = direct_patch(
                live_now.claude_exclusive_owner().as_ref(),
                projection.as_ref().unwrap_or(&empty),
            );
            claude_direct::run(
                &state.db,
                op_name,
                attached.then_some(&patch),
                pending_target,
            )
            .map_err(err)?;
        }
        AppType::Codex => {
            if !attached {
                commit_state(state, app, &pending_target)?;
                return Ok(());
            }
            let target = usable_direct(app, direct.as_ref());
            let owner = live_now.codex_owner();
            if let Err(error) = codex_direct::write_direct(
                &state.db,
                &state.codex_oauth_manager,
                op_name,
                owner,
                target,
                pending_target.clone(),
            ) {
                // Even if the direct provider cannot be written (for example the bound managed
                // account has been deleted), the client must not be left pointing at the proxy:
                // fall back to just clearing the key fields.
                log::warn!("写回直连的 Codex 配置失败，只清空关键字段: {error}");
                codex_direct::write_direct(
                    &state.db,
                    &state.codex_oauth_manager,
                    op_name,
                    owner,
                    None,
                    pending_target,
                )
                .map_err(err)?;
            }
        }
        AppType::Gemini => {
            let projection = attached.then(|| {
                direct_or_empty(
                    app,
                    direct.as_ref(),
                    gemini_direct::projection,
                    GeminiProjection::empty,
                )
            });
            gemini_direct::run(&state.db, op_name, projection.as_ref(), pending_target)
                .map_err(err)?;
        }
        AppType::GrokBuild => {
            let projection = attached.then(|| {
                direct_or_empty(app, direct.as_ref(), grok_direct::projection, || {
                    GrokProjection { table: None }
                })
            });
            grok_direct::run(
                &state.db,
                op_name,
                None,
                projection.as_ref(),
                pending_target,
            )
            .map_err(err)?;
        }
        AppType::ClaudeDesktop => {
            // Desktop's config is not part of the live projection; claude_desktop_config writes
            // its files directly: if the direct provider is a model card, write according to it;
            // if it is official (or there is none), revert to 1P.
            match usable_direct(app, direct.as_ref()) {
                Some(provider) => {
                    crate::claude_desktop_config::apply_provider(&state.db, provider)
                        .map_err(err)?;
                }
                None => crate::claude_desktop_config::restore_official().map_err(err)?,
            }
            commit_state(state, app, &pending_target)?;
        }
        AppType::ClaudeScience => {
            // Same shape, one level lower: the "file" is the daemon process.
            match usable_direct(app, direct.as_ref()) {
                Some(provider) => {
                    crate::claude_science::apply_direct_or_official(provider).map_err(err)?
                }
                None => crate::claude_science::restart_official().map_err(err)?,
            }
            commit_state(state, app, &pending_target)?;
        }
        _ => return Err(format!("{} 不支持本地路由", app.as_str())),
    }
    Ok(())
}

/// The projection of the direct provider. Even if it cannot be written (missing, the row carries
/// placeholders, no key), the client must not be left pointing at the proxy: fall back to just
/// clearing the key fields (`empty`).
fn direct_or_empty<P>(
    app: &AppType,
    direct: Option<&Provider>,
    project: impl FnOnce(&Provider) -> Result<P, AppError>,
    empty: impl FnOnce() -> P,
) -> P {
    usable_direct(app, direct)
        .map(project)
        .transpose()
        .unwrap_or_else(|error| {
            log::warn!(
                "写回直连的 {} 配置失败，只清空关键字段: {error}",
                app.as_str()
            );
            None
        })
        .unwrap_or_else(empty)
}

/// A direct provider that can be written back to live as is: one whose row carries a placeholder
/// (a leftover imported during an old-version takeover) won't do, otherwise the client would keep
/// pointing at a local proxy that is no longer there.
fn usable_direct<'a>(app: &AppType, direct: Option<&'a Provider>) -> Option<&'a Provider> {
    direct.filter(|provider| {
        let polluted = crate::services::ProxyService::config_has_proxy_placeholder(
            app,
            &provider.settings_config,
        );
        if polluted {
            log::warn!(
                "直连供应商 {} 的行里带着代理占位符，只清空关键字段",
                provider.id
            );
        }
        !polluted
    })
}

fn require_proxy_app(app: &AppType) -> Result<(), String> {
    if app.supports_local_proxy() {
        Ok(())
    } else {
        Err(format!("{} 不支持本地路由", app.as_str()))
    }
}

/// Take this app's proxy switch lock, then complete its last unfinished write. The mode, route and
/// direct pointer read afterwards are all settled. If a write function finds an unfinished
/// operation under the write lock, it completes it and then rejects the current write (see
/// `operation::recover_before_write`); completing it at the entry point spares the user a retry.
///
/// If it can't be completed (for example the local settings file can't be written and the pointer
/// can't be changed), reject this operation: what would be read then is still the pointer and mode
/// from before completion, and proceeding on that basis (for example only saving a row, believing
/// it isn't the current provider) would no longer match what was just done once that operation is
/// completed.
pub(crate) async fn lock_settled(
    state: &AppState,
    app: &AppType,
) -> Result<OwnedMutexGuard<()>, AppError> {
    let guard = state.proxy_service.lock_switch_for_app(app.as_str()).await;
    operation::settle(&state.db, app.as_str()).map_err(|error| {
        AppError::localized(
            "mode.unsettled",
            format!(
                "{} 上一次写配置文件的操作没做完，现在也补不完：{error}。本次什么都没做，请排查后重试",
                app.as_str()
            ),
            format!(
                "The previous write to {}'s config files is unfinished and cannot be completed now: {error}. Nothing was done; fix the cause and retry",
                app.as_str()
            ),
        )
    })?;
    Ok(guard)
}

/// [`lock_settled`] for synchronous code. Apps that don't support the proxy have no mode that
/// could be changed concurrently, so no lock is taken.
pub(crate) fn lock_settled_blocking(
    state: &AppState,
    app: &AppType,
) -> Result<Option<OwnedMutexGuard<()>>, AppError> {
    if !app.supports_local_proxy() {
        return Ok(None);
    }
    futures::executor::block_on(lock_settled(state, app)).map(Some)
}

/// Enter proxy mode. `stack_mode` true means Stack mode (in the UI it is an either-or with routing
/// mode, see [`StackState::enabled`]): the default provider (the proxy route) is added to the
/// member list, and the models of the other providers in the list are published to the client.
/// When already in proxy mode, rewrite according to the selected mode.
pub async fn enter(state: &AppState, app: &AppType, stack_mode: bool) -> Result<(), String> {
    enter_with_route(state, app, stack_mode, None).await
}

/// Same as [`enter`], where `route` is the routing target chosen in the confirmation dialog (the
/// default provider in Stack mode); `None` reuses the last route, or the direct provider if there
/// is none. When already in proxy mode (routing ↔ Stack), rewrite for the new mode and new target
/// under the same switch lock, without going through direct.
pub async fn enter_with_route(
    state: &AppState,
    app: &AppType,
    stack_mode: bool,
    route: Option<&str>,
) -> Result<(), String> {
    let result = try_enter_with_route(state, app, stack_mode, route).await;
    if let Err(error) = &result {
        log::error!(
            "[MODE] {} 进入{}模式失败（路由目标 {}）: {}",
            app.as_str(),
            mode_label(true, stack_mode),
            route.unwrap_or("沿用上次"),
            crate::error_for_log(error)
        );
    }
    result
}

async fn try_enter_with_route(
    state: &AppState,
    app: &AppType,
    stack_mode: bool,
    route: Option<&str>,
) -> Result<(), String> {
    require_proxy_app(app)?;
    if stack_mode && !stack::supports_stack(app) {
        return Err(format!(
            "{} 不支持聚合模式 ({} does not support the Aggregation mode)",
            app.as_str(),
            app.as_str()
        ));
    }
    let explicit = match route {
        Some(id) => {
            let target = provider(state, app, id)?.ok_or_else(|| format!("供应商不存在: {id}"))?;
            reject_unsupported_official(app, &target)?;
            Some(target)
        }
        None => None,
    };
    let result = match lock_settled(state, app).await {
        Ok(_guard) => enter_locked(state, app, op::ENTER, Some(stack_mode), explicit).await,
        Err(error) => Err(error.to_string()),
    };
    if result.is_err() {
        stop_server_if_unused(state).await;
    }
    result
}

/// When `stack_mode` is `None`, reuse the settled mode (attaching at startup). `explicit_route` is
/// the specified routing target; `None` reuses the last route.
async fn enter_locked(
    state: &AppState,
    app: &AppType,
    op_name: &str,
    stack_mode: Option<bool>,
    explicit_route: Option<Provider>,
) -> Result<(), String> {
    if !state.proxy_service.is_running().await {
        state.proxy_service.start().await?;
    }
    let mode = current::mode_state(app);
    let saved_route = match explicit_route {
        Some(route) => Some(route),
        None => route_provider(state, app, &mode)?,
    };
    let route = match saved_route {
        Some(route) => route,
        None => direct_provider(state, app)?.ok_or_else(|| {
            format!(
                "{} 没有当前供应商，无法进入代理模式 (No current provider for {})",
                app.as_str(),
                app.as_str()
            )
        })?,
    };
    let next_stack = match stack_mode {
        Some(on) => {
            let current = settled_stack(app)?;
            let mut next = current.clone();
            next.enabled = on;
            if on {
                add_default(app, &mut next, &route);
            }
            (next != current).then_some(next)
        }
        None => None,
    };
    // Only for logging; failing to read it does not block entering.
    let was_stack = settled_stack(app).is_ok_and(|stack| stack.enabled);
    let stack_on = stack_mode.unwrap_or(was_stack);
    let live_now = LiveNow::of(state, app, &mode)?;
    let rewritten = write_proxy(
        state,
        app,
        op_name,
        &route,
        &live_now,
        ModeState {
            mode: Some(Mode::Proxy),
            attached: true,
            proxy_route: Some(route.id.clone()),
            contract: None,
        },
        next_stack,
    )
    .await?;
    log::info!(
        "[MODE] {} {op_name}：{} → {}，路由 {}，客户端配置{}",
        app.as_str(),
        mode_label(mode.is_proxy(), was_stack),
        mode_label(true, stack_on),
        route.id,
        rewrite_label(rewritten)
    );
    state.proxy_service.set_active_target(app, &route).await;
    warn_if_official_route(state, app, &route).await;
    Ok(())
}

async fn warn_if_official_route(state: &AppState, app: &AppType, route: &Provider) {
    if route.category.as_deref() == Some("official")
        && !crate::services::provider::official_provider_supports_proxy_takeover(app, route)
    {
        state
            .proxy_service
            .emit(
                "proxy-official-warning",
                json!({ "appType": app.as_str(), "providerName": route.name }),
            )
            .await;
    }
}

/// Exit proxy mode: write the client back to the provider of the direct pointer, keeping the
/// route.
pub async fn exit(state: &AppState, app: &AppType) -> Result<(), String> {
    require_proxy_app(app)?;
    {
        let _guard = lock_settled(state, app).await.map_err(|e| e.to_string())?;
        exit_locked(state, app, false)?;
    }
    if let Err(error) = state.db.clear_provider_health_for_app(app.as_str()).await {
        log::warn!("清除 {} 健康状态失败: {error}", app.as_str());
    }
    stop_server_if_unused(state).await;
    Ok(())
}

/// Toggling between routing and Stack in settings: Claude Code and Codex that are in the other
/// mode (`stack` true means Stack mode) fall back to direct, keeping the member list. Returns the
/// apps that fell back to direct.
pub async fn exit_apps_in_mode(state: &AppState, stack: bool) -> Result<Vec<String>, String> {
    let mut exited = Vec::new();
    for app in PROXY_APPS.into_iter().filter(stack::supports_stack) {
        {
            let _guard = lock_settled(state, &app).await.map_err(|e| e.to_string())?;
            if !current::is_proxy(&app) || settled_stack(&app)?.enabled != stack {
                continue;
            }
            exit_locked(state, &app, false)?;
        }
        if let Err(error) = state.db.clear_provider_health_for_app(app.as_str()).await {
            log::warn!("清除 {} 健康状态失败: {error}", app.as_str());
        }
        exited.push(app.as_str().to_string());
    }
    // When no app exited, the service wasn't used this time: the user may have started it
    // manually, or Claude Desktop's model mapping is using it, so don't stop it.
    if !exited.is_empty() {
        stop_server_if_unused(state).await;
    }
    Ok(exited)
}

/// `keep_mode` true means detaching (quitting MultiClaude): mode and route stay, only the client
/// is pointed back to direct.
fn exit_locked(state: &AppState, app: &AppType, keep_mode: bool) -> Result<(), String> {
    let mode = current::mode_state(app);
    if keep_mode && !mode.attached {
        return Ok(());
    }
    if !keep_mode && !mode.is_proxy() && !mode.attached {
        log::debug!("[MODE] {} 已经是直连，不用退出", app.as_str());
        return Ok(());
    }
    let op_name = if keep_mode { op::DETACH } else { op::EXIT };
    let was_stack = settled_stack(app).is_ok_and(|stack| stack.enabled);
    let result = write_direct_for_exit(state, app, op_name, keep_mode, &mode);
    match &result {
        Ok(()) => log::info!(
            "[MODE] {} {op_name}：{} → {}，客户端配置写回直连供应商 {}",
            app.as_str(),
            mode_label(mode.is_proxy(), was_stack),
            if keep_mode {
                "客户端指回直连，模式保留"
            } else {
                "直连"
            },
            direct_provider(state, app)
                .ok()
                .flatten()
                .map_or_else(|| "（无）".to_string(), |provider| provider.id)
        ),
        Err(error) => log::error!(
            "[MODE] {} {op_name} 失败: {}",
            app.as_str(),
            crate::error_for_log(error)
        ),
    }
    result
}

fn write_direct_for_exit(
    state: &AppState,
    app: &AppType,
    op_name: &str,
    keep_mode: bool,
    mode: &ModeState,
) -> Result<(), String> {
    let live_now = LiveNow::of(state, app, mode)?;
    write_direct(
        state,
        app,
        op_name,
        &live_now,
        ModeState {
            mode: Some(if keep_mode && mode.is_proxy() {
                Mode::Proxy
            } else {
                Mode::Direct
            }),
            attached: false,
            proxy_route: mode.proxy_route.clone(),
            contract: None,
        },
    )
}

/// Stop the proxy service when no app is in proxy mode and Claude Desktop isn't using model
/// mapping either.
async fn stop_server_if_unused(state: &AppState) {
    if current::proxy_flags(PROXY_APPS).contains(&true)
        || crate::claude_desktop_config::current_provider_uses_proxy(&state.db)
    {
        return;
    }
    if state.proxy_service.is_running().await {
        if let Err(error) = state.proxy_service.stop().await {
            log::warn!("停止代理服务失败: {error}");
        }
    }
}

/// Bring up the proxy service when Claude Desktop's current provider is a model-mapping card but
/// the service isn't running: called once each after startup, switching to a mapping card and
/// applying a project. If it can't be started, only log it; the status banner on the Desktop page
/// will say the service isn't running.
pub async fn ensure_desktop_mapping_service(state: &AppState) {
    if !crate::claude_desktop_config::current_provider_uses_proxy(&state.db)
        || state.proxy_service.is_running().await
    {
        return;
    }
    if let Err(error) = state.proxy_service.start().await {
        log::error!("Claude Desktop 正在用模型映射，启动代理服务失败: {error}");
    }
}

/// Bring the proxy service in line after Claude Desktop changes cards (switching, applying a
/// project): when switching away from a mapping card, stop it if nobody else uses it; when
/// switching to a mapping card, start it. `was_mapping` is `current_provider_uses_proxy` from
/// before the change: stop only when a mapping card was switched away from; other card changes
/// leave the service alone, so a service the user started manually on the settings page isn't
/// stopped.
pub async fn sync_desktop_mapping_service(state: &AppState, was_mapping: bool) {
    if was_mapping && !crate::claude_desktop_config::current_provider_uses_proxy(&state.db) {
        stop_server_if_unused(state).await;
    }
    ensure_desktop_mapping_service(state).await;
}

/// "关闭本地路由" (turn off local routing): everything falls back to direct, then the proxy service is
/// stopped.
pub async fn exit_all(state: &AppState) -> Result<(), String> {
    let mut errors = Vec::new();
    for app in PROXY_APPS {
        let result = match lock_settled(state, &app).await {
            Ok(_guard) => exit_locked(state, &app, false),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = result {
            errors.push(format!("{}: {error}", app.as_str()));
        }
    }
    if state.proxy_service.is_running().await {
        if let Err(error) = state.proxy_service.stop().await {
            log::warn!("停止代理服务失败: {error}");
        }
    }
    if let Err(error) = state.db.clear_all_provider_health().await {
        log::warn!("重置健康状态失败: {error}");
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("；"))
    }
}

/// When quitting MultiClaude: point all clients attached to the proxy back to direct (mode
/// unchanged, attached again on next startup), then stop the proxy service.
pub async fn detach_all(state: &AppState) {
    for app in PROXY_APPS {
        let result = match lock_settled(state, &app).await {
            Ok(_guard) => exit_locked(state, &app, true),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = result {
            log::error!("退出时把 {} 指回直连失败: {error}", app.as_str());
        }
    }
    if state.proxy_service.is_running().await {
        if let Err(error) = state.proxy_service.stop().await {
            log::warn!("退出时停止代理服务失败: {error}");
        }
    }
}

/// Manual route change in proxy mode. The caller holds the switch lock. The direct pointer is
/// unchanged.
pub async fn switch_route_locked(
    state: &AppState,
    app: &AppType,
    target: &Provider,
) -> Result<(), String> {
    let mode = current::mode_state(app);
    if !mode.is_proxy() {
        return Err(format!("{} 不在代理模式", app.as_str()));
    }
    let new_state = ModeState {
        proxy_route: Some(target.id.clone()),
        ..mode.clone()
    };
    // In Stack mode the default provider is in the member list too: if the provider being made
    // default (for example clicked in the tray) has not been added yet, add it as well.
    let current = settled_stack(app)?;
    let mut next = current.clone();
    if next.enabled {
        add_default(app, &mut next, target);
    }
    let next_stack = (next != current).then_some(next);
    let rewritten = if !mode.attached {
        commit_state(
            state,
            app,
            &PendingTarget {
                state: Some(new_state),
                stack: next_stack,
                ..PendingTarget::default()
            },
        )?;
        false
    } else {
        let live_now = LiveNow::of(state, app, &mode)?;
        write_proxy(
            state,
            app,
            op::ROUTE,
            target,
            &live_now,
            new_state,
            next_stack,
        )
        .await?
    };
    // Recompute the contract through here after editing the routed provider too: when the route
    // didn't change and no file was touched, don't record it.
    if rewritten || !mode.routes_to(&target.id) {
        log::info!(
            "[MODE] {} {}：{}模式路由 {} → {}，客户端配置{}",
            app.as_str(),
            op::ROUTE,
            mode_label(true, current.enabled),
            mode.proxy_route.as_deref().unwrap_or("（无）"),
            target.id,
            rewrite_label(rewritten)
        );
    }
    state.proxy_service.set_active_target(app, target).await;
    Ok(())
}

/// Manual route change in proxy mode (takes the switch lock). Switching to an official provider
/// that doesn't support the proxy is rejected.
pub async fn switch_route(
    state: &AppState,
    app: &AppType,
    provider_id: &str,
) -> Result<(), String> {
    switch_route_checked(state, app, provider_id, false).await
}

/// Switch to queue P1 when failover is enabled (takes the switch lock). Stack mode does no
/// failover and rejects it: otherwise the default provider would be swapped out. The mode has to
/// be checked inside the lock, after completing the last unfinished operation; what is read
/// outside the lock may be stale.
pub async fn switch_route_for_failover(
    state: &AppState,
    app: &AppType,
    provider_id: &str,
) -> Result<(), String> {
    switch_route_checked(state, app, provider_id, true).await
}

async fn switch_route_checked(
    state: &AppState,
    app: &AppType,
    provider_id: &str,
    reject_stacked: bool,
) -> Result<(), String> {
    require_proxy_app(app)?;
    let target =
        provider(state, app, provider_id)?.ok_or_else(|| format!("供应商不存在: {provider_id}"))?;
    reject_unsupported_official(app, &target)?;
    let _guard = lock_settled(state, app).await.map_err(|e| e.to_string())?;
    if reject_stacked && current::is_proxy(app) && settled_stack(app)?.enabled {
        return Err(
            "聚合模式不做故障转移，请先换回路由模式 (The Aggregation mode has no failover; switch back to the routing mode first)"
                .to_string(),
        );
    }
    switch_route_locked(state, app, &target).await
}

/// Set the proxy route (the default provider in aggregation mode), whatever the current mode is.
/// In direct mode only record the pointer, to be used the next time routing / aggregation mode is
/// entered, leaving client files and mode untouched; when already in proxy mode it is a route
/// change and takes effect right away.
pub async fn set_route(state: &AppState, app: &AppType, provider_id: &str) -> Result<(), String> {
    require_proxy_app(app)?;
    let target =
        provider(state, app, provider_id)?.ok_or_else(|| format!("供应商不存在: {provider_id}"))?;
    reject_unsupported_official(app, &target)?;
    let _guard = lock_settled(state, app).await.map_err(|e| e.to_string())?;
    let mode = current::mode_state(app);
    if mode.is_proxy() {
        return switch_route_locked(state, app, &target).await;
    }
    if mode.proxy_route.as_deref() == Some(provider_id) {
        return Ok(());
    }
    let previous = mode.proxy_route.clone();
    commit_state(
        state,
        app,
        &PendingTarget {
            state: Some(ModeState {
                proxy_route: Some(target.id),
                ..mode
            }),
            ..PendingTarget::default()
        },
    )?;
    log::info!(
        "[MODE] {} 直连模式下记下路由 {} → {}，下次进入路由 / 聚合模式时用",
        app.as_str(),
        previous.as_deref().unwrap_or("（无）"),
        provider_id
    );
    Ok(())
}

/// In proxy mode you cannot switch to an official provider that doesn't support the proxy (except
/// the Codex official account, which uses the client's own login).
pub fn reject_unsupported_official(app: &AppType, provider: &Provider) -> Result<(), String> {
    if provider.category.as_deref() == Some("official")
        && !crate::services::provider::official_provider_supports_proxy_takeover(app, provider)
    {
        return Err(
            "代理模式下不能切换到官方供应商 (Cannot switch to an official provider in proxy mode)"
                .to_string(),
        );
    }
    Ok(())
}

/// Adding or removing a Stack model failed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StackWriteError {
    /// Partially written: the client files may be half new and half old; they are completed from
    /// pending the next time this app is operated on or MultiClaude restarts, ending up with the
    /// new member list. When false, nothing was changed.
    pub partial: bool,
    pub message: String,
}

impl StackWriteError {
    pub(crate) fn unchanged(message: impl Into<String>) -> Self {
        Self {
            partial: false,
            message: message.into(),
        }
    }
}

/// Whether it can be added to the Stack. Official accounts can't: the Claude official subscription
/// doesn't go through the proxy in the first place; Codex official can be a route, but it relies
/// on the client's own login for account verification and can't be a Stack target. A Codex row
/// also has to be parseable: its models must be written into the catalog.
fn check_stack_member(app: &AppType, provider: &Provider) -> Result<(), String> {
    // Science's official card joins as "Claude on the subscription": the
    // gateway forwards Science's own signed requests to Anthropic unchanged.
    if matches!(app, AppType::ClaudeScience) && crate::claude_science::is_official(provider) {
        return Ok(());
    }
    let official = match app {
        AppType::Codex => codex_direct::is_official(provider),
        _ => provider.category.as_deref() == Some("official"),
    };
    if official {
        return Err(
            "官方账号不能加入聚合 (An official account cannot join the aggregation)".to_string(),
        );
    }
    if matches!(app, AppType::Codex) {
        codex_direct::check_stack_member(provider).map_err(err)?;
    }
    Ok(())
}

/// In Stack mode the default provider is in the member list too (shown as "已添加" (added) in the
/// UI). Official accounts can only be the default and can't be added to the Stack, and Codex rows
/// whose config can't be parsed aren't added either (writing them as default would fail anyway).
fn add_default(app: &AppType, stack: &mut StackState, route: &Provider) {
    if check_stack_member(app, route).is_err() {
        return;
    }
    stack::allocate_key(stack, route);
    if !stack.is_member(&route.id) {
        stack.members.push(route.id.clone());
    }
}

/// Add or remove one Stack provider. `enabled` is the target value, not a "toggle": when a user
/// thinks it failed and clicks again, the previous operation is completed first and then the same
/// target value applied, which is a no-op rather than an undo.
///
/// In proxy mode and attached, the new member list takes part in the contract computation and is
/// committed in the same operation as the client files (if the contract didn't change, only the
/// list is settled); otherwise only the list is settled and it takes effect the next time proxy
/// mode is entered. On removal the key stays in the registry.
///
/// On success, returns a notice when the client can't see the Stack models, or can't see all of
/// them (see [`StackView::notice`]). There are two kinds of failure (see
/// [`StackWriteError::partial`]): if the operation fails before publishing starts, nothing was
/// changed; if publishing has started, pending remains, awaiting roll-forward.
pub async fn set_stack_member(
    state: &AppState,
    app: &AppType,
    provider_id: &str,
    enabled: bool,
) -> Result<Option<&'static str>, StackWriteError> {
    if !stack::supports_stack(app) {
        return Err(StackWriteError::unchanged(format!(
            "{} 不支持聚合的模型 ({} does not support aggregated models)",
            app.as_str(),
            app.as_str()
        )));
    }
    let _guard = lock_settled(state, app)
        .await
        .map_err(|error| StackWriteError::unchanged(error.to_string()))?;
    if let Err(message) = set_stack_member_locked(state, app, provider_id, enabled).await {
        let partial = operation::pending_published(&DeviceStore::for_device(), app.as_str())
            .unwrap_or_else(|error| {
                log::warn!("读取 {} 的写前意图失败: {error}", app.as_str());
                None
            })
            == Some(true);
        return Err(StackWriteError { partial, message });
    }
    // The member list has already been settled: failing to read the notice must not be reported
    // as a failed save (the UI would think nothing changed).
    Ok(match app {
        AppType::Codex => settled_stack(app)
            .ok()
            .and_then(|stack| codex_stack_notice(state, &stack)),
        _ => None,
    })
}

async fn set_stack_member_locked(
    state: &AppState,
    app: &AppType,
    provider_id: &str,
    enabled: bool,
) -> Result<(), String> {
    let current = settled_stack(app)?;
    let mut next = current.clone();
    if enabled {
        let target = provider(state, app, provider_id)?
            .ok_or_else(|| format!("供应商不存在: {provider_id}"))?;
        check_stack_member(app, &target)?;
        stack::allocate_key(&mut next, &target);
        if !next.is_member(provider_id) {
            next.members.push(provider_id.to_string());
        }
    } else {
        let mode = current::mode_state(app);
        if current.enabled && mode.routes_to(provider_id) {
            return Err(
                "默认供应商不能移除，请先把别的供应商设为默认 (The default provider cannot be removed; set another provider as the default first)"
                    .to_string(),
            );
        }
        next.members.retain(|id| id != provider_id);
    }
    if next == current {
        return Ok(());
    }

    match attached_route(state, app)? {
        Some((mode, route)) => {
            let live_now = LiveNow::of(state, app, &mode)?;
            write_proxy(state, app, op::STACK, &route, &live_now, mode, Some(next))
                .await
                .map(|_| ())
        }
        None => commit_state(
            state,
            app,
            &PendingTarget {
                stack: Some(next),
                ..PendingTarget::default()
            },
        ),
    }
}

/// The state of Stack mode, each provider in the member list and the model ids it publishes (for
/// the frontend).
pub fn stack_views(state: &AppState, app: &AppType) -> Result<StackView, String> {
    if !stack::supports_stack(app) {
        return Ok(StackView::default());
    }
    let stack = settled_stack(app)?;
    let mode = current::mode_state(app);
    let route = mode.proxy_route.as_deref().filter(|_| mode.is_proxy());
    let members = stack::members(&state.db, app, &stack, route).map_err(err)?;
    let (notice, notice_reasons) = match app {
        AppType::Codex => codex_stack_notice_with_reasons(state, &stack)
            .map_or((None, Vec::new()), |(notice, reasons)| {
                (Some(notice), reasons)
            }),
        _ => (None, Vec::new()),
    };
    Ok(StackView {
        active: mode.is_proxy() && stack.enabled,
        members: stack::member_views(app, &members),
        notice,
        notice_reasons,
        stale_clients: None,
        stale_revision: None,
    })
}

/// [`stack_views`] plus whether the Codex client may be caching an old login or model list
/// (requires reading the process table, so it goes to the blocking thread pool). Neither the
/// account nor the catalog check depends on the mode: switching accounts and switching between
/// direct and routing also leave an already started client holding the old login or old catalog,
/// so it equally needs a restart. When the routed provider manages its catalog itself, a restart
/// won't make MultiClaude's catalog visible either, and `notice` already explains that, so the
/// catalog isn't checked. It is still checked when there is no catalog (direct, or the routed
/// provider has no catalog configured): a client started while MultiClaude's catalog was in place
/// still holds it.
pub async fn stack_view_with_clients(state: &AppState, app: &AppType) -> Result<StackView, String> {
    let mut view = stack_views(state, app)?;
    if matches!(app, AppType::Codex) {
        let check_catalog = view.notice != Some("routeOwnsCatalog");
        (view.stale_clients, view.stale_revision) = codex_direct::off_runtime(move || {
            let stale =
                codex_client_catalog::stale_clients(&DeviceStore::for_device(), check_catalog);
            let revision = stale.map(|_| codex_client_catalog::revision());
            (stale, revision)
        })
        .await
        .map_err(err)?;
    }
    Ok(view)
}

/// In Stack mode Codex has Stack models to publish, but the client can't see them or can't see all
/// of them: the routed provider manages its own model catalog file (Stack models aren't
/// published); or official is the default and the last catalog write didn't obtain the official
/// list, or the obtained list has no selectable model (the local Codex is too old).
fn codex_stack_notice(state: &AppState, stack: &StackState) -> Option<&'static str> {
    codex_stack_notice_with_reasons(state, stack).map(|(notice, _)| notice)
}

/// [`codex_stack_notice`] plus the reason codes for failing to fetch the list (see
/// [`StackView::notice_reasons`]).
fn codex_stack_notice_with_reasons(
    state: &AppState,
    stack: &StackState,
) -> Option<(&'static str, Vec<&'static str>)> {
    use codex_official_models::NativeSource;
    let (_, route) = attached_route(state, &AppType::Codex).ok()??;
    let published =
        stack::published_members(&state.db, &AppType::Codex, stack, Some(&route.id)).ok()?;
    if published.is_empty() {
        return None;
    }
    if codex_direct::route_owns_catalog(&route) {
        return Some(("routeOwnsCatalog", Vec::new()));
    }
    if !codex_direct::is_official(&route) {
        return None;
    }
    match codex_official_models::last_source()? {
        NativeSource::Fetched => None,
        NativeSource::Bundled(official) => Some(("officialModelsBundled", vec![official.code()])),
        NativeSource::Unavailable { official, bundled } => Some((
            "officialModelsUnavailable",
            vec![official.code(), bundled.code()],
        )),
        NativeSource::Outdated => Some(("officialModelsOutdated", Vec::new())),
    }
}

/// In Codex Stack mode the aggregated models are blocked by the routed provider's own model
/// catalog (`routeOwnsCatalog`, called only when the user clicks on the notice): remove the
/// `model_catalog_json` in its row that points to another file, rewrite according to the current
/// route, and use the catalog generated by MultiClaude instead. Returns the notice that still
/// remains afterwards.
///
/// Change the row first and then write the client: if the write fails, the next rewrite projects
/// from the new row, and the pointer is cleared all the same.
pub async fn adopt_codex_stack_catalog(state: &AppState) -> Result<Option<&'static str>, String> {
    let app = AppType::Codex;
    let _guard = lock_settled(state, &app).await.map_err(err)?;
    let Some((mode, mut route)) = attached_route(state, &app)? else {
        return Ok(None);
    };
    if let Some(settings) = codex_direct::settings_without_row_catalog(&route) {
        state
            .db
            .update_provider_settings_config(app.as_str(), &route.id, &settings)
            .map_err(err)?;
        route.settings_config = settings;
    }
    let live_now = LiveNow::of(state, &app, &mode)?;
    write_proxy(state, &app, op::CATALOG, &route, &live_now, mode, None).await?;
    Ok(settled_stack(&app)
        .ok()
        .and_then(|stack| codex_stack_notice(state, &stack)))
}

/// The "经典子 agent" (classic subagents) switch (`codex_stack_classic_subagents`) changed: in Stack
/// mode, Codex rewrites the client with the new merged catalog (the catalog is in the contract, so
/// if it didn't change nothing is done). Outside Stack mode the catalog has no rows governed by
/// this switch; they are written according to it when Stack is entered.
pub async fn resync_codex_stack_catalog(state: &AppState) -> Result<(), String> {
    let app = AppType::Codex;
    let _guard = lock_settled(state, &app).await.map_err(err)?;
    if !settled_stack(&app)?.enabled {
        return Ok(());
    }
    let Some((mode, route)) = attached_route(state, &app)? else {
        return Ok(());
    };
    let live_now = LiveNow::of(state, &app, &mode)?;
    write_proxy(state, &app, op::APPLY, &route, &live_now, mode, None)
        .await
        .map(|_| ())
}

/// The routed provider's row or the proxy address changed: rewrite the client with the new
/// contract (if the contract didn't change nothing is done). The caller holds the switch lock.
pub async fn resync_route_locked(state: &AppState, app: &AppType) -> Result<(), String> {
    let Some((_, route)) = attached_route(state, app)? else {
        return Ok(());
    };
    switch_route_locked(state, app, &route).await
}

/// The row of `provider` was saved in proxy mode: if it is the proxy route, rewrite the proxy
/// contract with the new row; if it is in the Stack member list, the models and window it
/// publishes are in the contract, so recompute for the current route. If the contract didn't
/// change, client files are untouched; in all other cases nothing is done. The caller holds the
/// switch lock.
pub async fn resync_saved_row_locked(
    state: &AppState,
    app: &AppType,
    provider: &Provider,
) -> Result<(), String> {
    let mode = current::mode_state(app);
    if !mode.is_proxy() {
        return Ok(());
    }
    if mode.routes_to(&provider.id) {
        return switch_route_locked(state, app, provider).await;
    }
    let in_stack = stack::is_member(app, &provider.id).unwrap_or_else(|error| {
        log::warn!("读取 {} 的 Stack 模型失败: {error}", app.as_str());
        false
    });
    if in_stack {
        return resync_route_locked(state, app).await;
    }
    Ok(())
}

pub async fn resync_route(state: &AppState, app: &AppType) -> Result<(), String> {
    let _guard = lock_settled(state, app).await.map_err(|e| e.to_string())?;
    resync_route_locked(state, app).await
}

/// Background check (at MultiClaude startup and every 15 minutes afterwards): when Codex official
/// is the route and Stack models are published, refresh the official model cache of the target
/// login if it is missing or expired (this always goes online); if the client is behind the cache
/// (the list just changed, or an earlier rewrite failed), rewrite the client files.
pub async fn check_codex_official_models(state: &AppState) {
    refresh_codex_official_models(state).await;
    resync_codex_if_behind(state).await;
}

/// Predicting the login may read the keychain, and refreshing runs a subprocess and goes online:
/// all of it goes to the blocking thread pool.
async fn refresh_codex_official_models(state: &AppState) {
    let state = state.clone();
    let _ = codex_direct::off_runtime(move || {
        let login = match codex_official_login_now(&state, &AppType::Codex) {
            Ok(Some(login)) => login,
            Ok(None) => return,
            Err(error) => {
                log::debug!("检查 Codex 官方模型列表时预测登录失败: {error}");
                return;
            }
        };
        let Some(version) = codex_official_models::needs_refresh(&login) else {
            codex_official_models::catch_up_after_fallback(&login);
            return;
        };
        if let Err(error) = codex_official_models::refresh(&login, &version) {
            log::warn!("刷新 Codex 官方模型列表失败: {error}");
        }
    })
    .await;
}

/// The official list in the cache is newer than the client files: rewrite according to the current
/// route (if the contract didn't change nothing is done). On failure put the flag back and retry
/// at the next checkpoint.
pub async fn resync_codex_if_behind(state: &AppState) {
    if !codex_official_models::take_client_behind() {
        return;
    }
    if let Err(error) = resync_route(state, &AppType::Codex).await {
        codex_official_models::mark_client_behind();
        log::warn!("Codex 官方模型列表更新后重写客户端文件失败，下次检查再试: {error}");
    }
}

/// The login Codex would use right now (in proxy mode, attached, official as route, Stack models
/// published).
fn codex_official_login_now(
    state: &AppState,
    app: &AppType,
) -> Result<Option<codex_official_models::OfficialLogin>, String> {
    let Some((mode, route)) = attached_route(state, app)? else {
        return Ok(None);
    };
    let members = published_members(state, app, &settled_stack(app)?, &route)?;
    if !codex_direct::needs_official_rows(&route, &members) {
        return Ok(None);
    }
    let live_now = LiveNow::of(state, app, &mode)?;
    let owner = live_now.codex_owner();
    let base_url = codex_direct::configured_proxy_base_url(&state.db);
    let spec = codex_direct::Target::Proxy {
        route: &route,
        base_url: &base_url,
        stack: &members,
    };
    let prepared = codex_direct::prepare(&state.codex_oauth_manager, &owner, &spec).map_err(err)?;
    codex_direct::predicted_official_login(&state.db, &owner, &spec, &prepared)
        .map(Result::ok)
        .map_err(err)
}

/// After the proxy address changes, rewrite every app attached to the proxy with the new address.
/// A failure in one app (for example an unparseable config file) doesn't affect the others: nobody
/// is listening on the old address any more, so a skipped app would never connect. Failures are
/// collected and reported.
pub async fn resync_routes(state: &AppState) -> Result<(), String> {
    let mut failures = Vec::new();
    for app in PROXY_APPS {
        if let Err(error) = resync_route(state, &app).await {
            log::warn!("按新的代理地址重写 {} 失败: {error}", app.as_str());
            failures.push(format!("{}: {error}", app.as_str()));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

/// Record the new route after a successful failover: only the proxy's upstream is changed, no
/// client files are written (contract compatibility is not checked in this round). Returns whether
/// the route actually changed.
///
/// Stack mode does no failover: what arrives then is the result of a request sent before Stack
/// mode was entered, which is stale, so drop it. Recording it would swap out the default provider
/// without adding it to the member list or rewriting the models published to the client.
pub async fn record_failover_route(
    state: &AppState,
    app: &AppType,
    provider_id: &str,
) -> Result<bool, String> {
    let _guard = lock_settled(state, app).await.map_err(|e| e.to_string())?;
    let mode = current::mode_state(app);
    if !mode.is_proxy() || mode.proxy_route.as_deref() == Some(provider_id) {
        return Ok(false);
    }
    if settled_stack(app)?.enabled {
        log::info!(
            "[Failover] {} 在 Stack 模式，忽略进入之前的请求转移到 {provider_id} 的结果",
            app.as_str()
        );
        return Ok(false);
    }
    let Some(target) = provider(state, app, provider_id)? else {
        return Err(format!("供应商不存在: {provider_id}"));
    };
    commit_state(
        state,
        app,
        &PendingTarget {
            state: Some(ModeState {
                proxy_route: Some(provider_id.to_string()),
                ..mode
            }),
            ..PendingTarget::default()
        },
    )?;
    state.proxy_service.set_active_target(app, &target).await;
    Ok(true)
}

/// At startup: first determine each app's mode from the takeover state left by old versions (first
/// run of the new version, or upgrading again after a downgrade), then attach the apps in proxy
/// mode. This must happen after completing the last unfinished write and after the automatic
/// extraction of the common config snippet.
///
/// | `proxy_config.enabled` | Backup row or placeholder | Action |
/// |---|---|---|
/// | 1 | none | proxy mode, attach |
/// | 1 | present | don't replay the backup, write the proxy contract directly; dump the backup row to a local file, then delete it |
/// | 0 | present | write back the direct projection |
/// | 0 | none | direct |
///
/// When there are leftovers, `enabled` wins (the old version was the last writer); when there are
/// none, `live-state.json` wins, and if it has no value yet, decide by `enabled`.
pub async fn startup(state: &AppState) {
    for app in PROXY_APPS {
        let result = match lock_settled(state, &app).await {
            Ok(_guard) => startup_app(state, &app).await,
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = result {
            log::error!("启动时恢复 {} 的模式失败: {error}", app.as_str());
        }
    }
    // An app whose attach failed and fell back to direct may already have brought up the proxy.
    stop_server_if_unused(state).await;
    ensure_desktop_mapping_service(state).await;
    // Record the catalog a newly started Codex would read: this covers operations completed at
    // startup and external modifications made while MultiClaude wasn't running.
    codex_client_catalog::observe(&DeviceStore::for_device());
}

async fn startup_app(state: &AppState, app: &AppType) -> Result<(), String> {
    let had_backup = drain_legacy_backup(state, app).await;
    let mut mode = current::mode_state(app);
    // Placeholders written by the new version's own attach don't count as leftovers (for example
    // when there was no time to detach during a restart for an update).
    let placeholder = !mode.attached && state.proxy_service.live_has_proxy_placeholder(app);
    let legacy = had_backup || placeholder;
    let (enabled, _) = state.db.get_proxy_flags_sync(app.as_str());
    let want_proxy = if legacy {
        enabled
    } else {
        mode.mode.map_or(enabled, |mode| mode == Mode::Proxy)
    };

    if placeholder {
        // Takeover state left by an old version: the client holds the old contract. Treat it as
        // "attached"; the projection below replaces it wholesale.
        mode.attached = true;
    }

    if want_proxy {
        let mode = ModeState {
            mode: Some(Mode::Proxy),
            ..mode
        };
        commit_state(state, app, &PendingTarget::mode(mode))?;
        match enter_locked(state, app, op::ATTACH, None, None).await {
            Ok(()) => return Ok(()),
            Err(error) => {
                log::error!("启动时接上 {} 的代理失败，退回直连: {error}", app.as_str());
                let stack = stack::supports_stack(app)
                    && settled_stack(app)
                        .map(|stack| stack.enabled)
                        .unwrap_or(false);
                startup_attach_failures()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(StartupAttachFailure {
                        app_type: app.as_str().to_string(),
                        stack,
                        error: error.clone(),
                    });
                exit_locked(state, app, false)?;
                return Err(error);
            }
        }
    }

    if mode.attached || mode.mode != Some(Mode::Direct) {
        if placeholder {
            log::warn!(
                "{} 的客户端配置里有旧版接管留下的代理占位符，已写回直连配置",
                app.as_str()
            );
        }
        let live_now = if mode.attached {
            LiveNow::Proxy {
                contract: mode.contract.clone(),
                route: route_provider(state, app, &mode)?,
            }
        } else {
            LiveNow::Direct(direct_provider(state, app)?)
        };
        write_direct(
            state,
            app,
            op::EXIT,
            &live_now,
            ModeState {
                mode: Some(Mode::Direct),
                attached: false,
                proxy_route: mode.proxy_route,
                contract: None,
            },
        )?;
    }
    Ok(())
}

/// The old version's takeover backup row: don't replay it; dump it to a local file and delete it.
/// If it stayed, an old version started after a downgrade would write this stale snapshot back
/// into the client.
async fn drain_legacy_backup(state: &AppState, app: &AppType) -> bool {
    let backup = match state.db.get_live_backup(app.as_str()).await {
        Ok(Some(backup)) => backup,
        Ok(None) => return false,
        Err(error) => {
            log::warn!("读取 {} 的旧接管备份失败: {error}", app.as_str());
            return false;
        }
    };
    let dir = crate::config::get_home_dir()
        .join(crate::config::APP_CONFIG_DIR_NAME)
        .join("backups")
        .join("proxy-live-backup");
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let path = dir.join(format!("{}-{stamp}.json", app.as_str()));
    let saved = serde_json::to_vec_pretty(&json!({
        "app": app.as_str(),
        "backedUpAt": backup.backed_up_at,
        "originalConfig": serde_json::from_str::<Value>(&backup.original_config)
            .unwrap_or(Value::String(backup.original_config.clone())),
    }))
    .map_err(err)
    .and_then(|bytes| {
        std::fs::create_dir_all(&dir).map_err(err)?;
        crate::config::atomic_write_private(&path, &bytes).map_err(err)
    });
    match saved {
        Ok(()) => {
            if let Err(error) = state.db.delete_live_backup(app.as_str()).await {
                log::warn!("删除 {} 的旧接管备份失败: {error}", app.as_str());
            } else {
                log::info!(
                    "{} 的旧接管备份已转存到 {} 并从数据库删除",
                    app.as_str(),
                    path.display()
                );
            }
        }
        Err(error) => log::warn!(
            "转存 {} 的旧接管备份失败，保留数据库里的备份行: {error}",
            app.as_str()
        ),
    }
    true
}

/// For the frontend: the direct pointer (in proxy mode, the provider written back when exiting the
/// proxy).
pub fn direct_provider_id(state: &AppState, app: &AppType) -> Result<Option<String>, AppError> {
    current::provider_for(&state.db, app, Purpose::Direct)
}

/// The mode line of the app page: which mode is currently in effect, where it routes to (in direct
/// mode, the provider last routed to), and the direct provider.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppModeView {
    /// `direct` / `route` / `stack`
    pub mode: &'static str,
    /// The client files point at the proxy (true while MultiClaude is running; detached on quit)
    pub attached: bool,
    pub route_provider_id: Option<String>,
    pub direct_provider_id: Option<String>,
}

pub fn app_mode_view(state: &AppState, app: &AppType) -> Result<AppModeView, String> {
    require_proxy_app(app)?;
    let mode = current::mode_state(app);
    let name = if !mode.is_proxy() {
        "direct"
    } else if stack::supports_stack(app) && settled_stack(app)?.enabled {
        "stack"
    } else {
        "route"
    };
    Ok(AppModeView {
        mode: name,
        attached: mode.attached,
        route_provider_id: mode.proxy_route,
        direct_provider_id: direct_provider_id(state, app).map_err(err)?,
    })
}

/// Apps that failed to attach to the proxy at startup and fell back to direct. Taken once when the
/// UI opens, to show a message on the app page with a "重试" (retry) action.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupAttachFailure {
    pub app_type: String,
    pub stack: bool,
    pub error: String,
}

fn startup_attach_failures() -> &'static std::sync::Mutex<Vec<StartupAttachFailure>> {
    static FAILURES: std::sync::OnceLock<std::sync::Mutex<Vec<StartupAttachFailure>>> =
        std::sync::OnceLock::new();
    FAILURES.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Peek at the attach failures recorded at startup (without clearing): the tray's problem section
/// keeps its own copy, and the UI still takes them.
pub fn startup_attach_failures_snapshot() -> Vec<StartupAttachFailure> {
    startup_attach_failures()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Take the attach failures recorded at startup (cleared once taken).
pub fn take_startup_attach_failures() -> Vec<StartupAttachFailure> {
    std::mem::take(
        &mut *startup_attach_failures()
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    )
}

#[cfg(test)]
mod tests {
    //! Credentials and model aliases in the proxy contract (migrated from the old takeover field
    //! tests: #3784, #4919, #1049).
    use super::*;
    use crate::provider::ProviderMeta;
    use serde_json::Map;
    use std::path::Path;

    fn assert_env_str(env: &Map<String, Value>, key: &str, expected: Option<&str>) {
        assert_eq!(env.get(key).and_then(Value::as_str), expected, "{key}");
    }

    fn stack_member(id: &str, env: Value) -> Provider {
        Provider::with_id(id.to_string(), id.to_string(), json!({ "env": env }), None)
    }

    /// Contract exclusive fields in Stack mode: `route` is the default provider, `others` are the
    /// members publishing the remaining models.
    fn stack_exclusive(route: &Provider, others: &[&Provider]) -> Map<String, Value> {
        let stack: Vec<StackModel> = std::iter::once(route)
            .chain(others.iter().copied())
            .flat_map(|provider| stack::claude_models(&provider.id, provider))
            .collect();
        let default = stack.first().cloned();
        let (projection, contract) = claude_contract(
            route,
            "http://127.0.0.1:15721",
            &stack,
            default.as_ref(),
            others,
        );
        assert_eq!(contract.exclusive, projection.exclusive);
        projection.exclusive
    }

    #[test]
    fn stack_turns_off_a_feature_when_any_member_needs_it_off() {
        let route = stack_member("kimi", json!({ "ANTHROPIC_MODEL": "kimi-k3" }));
        let atlas = stack_member(
            "atlas",
            json!({
                "ANTHROPIC_MODEL": "sonnet-5",
                "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS": "1",
                "CLAUDE_CODE_AUTO_MODE_SERVER": "0",
                "CLAUDE_CODE_EXTRA_BODY": "{\"x\":1}",
                "CLAUDE_CODE_DISABLE_THINKING": "1"
            }),
        );
        let exclusive = stack_exclusive(&route, &[&atlas]);

        assert_env_str(
            &exclusive,
            "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
            Some("1"),
        );
        assert_env_str(&exclusive, "CLAUDE_CODE_AUTO_MODE_SERVER", Some("0"));
        // Extra request body and disabling thinking follow only the default provider and are not
        // merged in.
        assert_env_str(&exclusive, "CLAUDE_CODE_EXTRA_BODY", None);
        assert_env_str(&exclusive, "CLAUDE_CODE_DISABLE_THINKING", None);
    }

    #[test]
    fn stack_does_not_take_a_member_switch_that_keeps_the_feature_on() {
        let route = stack_member("kimi", json!({ "ANTHROPIC_MODEL": "kimi-k3" }));
        let other = stack_member(
            "other",
            json!({
                "ANTHROPIC_MODEL": "m",
                "CLAUDE_CODE_AUTO_MODE_SERVER": "1",
                "CLAUDE_CODE_DISABLE_ARTIFACT": "0"
            }),
        );
        let exclusive = stack_exclusive(&route, &[&other]);

        assert_env_str(&exclusive, "CLAUDE_CODE_AUTO_MODE_SERVER", None);
        assert_env_str(&exclusive, "CLAUDE_CODE_DISABLE_ARTIFACT", None);
    }

    #[test]
    fn stack_keeps_a_feature_on_only_when_every_member_turns_it_on() {
        let route = stack_member(
            "eflow",
            json!({ "ANTHROPIC_MODEL": "m-1", "ENABLE_TOOL_SEARCH": "true" }),
        );
        let with = stack_member(
            "with",
            json!({ "ANTHROPIC_MODEL": "m-2", "ENABLE_TOOL_SEARCH": "1" }),
        );
        let without = stack_member("without", json!({ "ANTHROPIC_MODEL": "m-3" }));

        assert_env_str(
            &stack_exclusive(&route, &[&with]),
            "ENABLE_TOOL_SEARCH",
            Some("true"),
        );
        assert_env_str(
            &stack_exclusive(&route, &[&with, &without]),
            "ENABLE_TOOL_SEARCH",
            None,
        );
    }

    #[test]
    fn route_mode_keeps_only_the_route_switches() {
        let route = stack_member(
            "eflow",
            json!({ "ANTHROPIC_MODEL": "m-1", "ENABLE_TOOL_SEARCH": "true" }),
        );
        let other = stack_member(
            "atlas",
            json!({
                "ANTHROPIC_MODEL": "m-2",
                "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS": "1"
            }),
        );
        // Without published Stack models (routing mode) the contract is the same as before,
        // ignoring other providers.
        let (projection, _) =
            claude_contract(&route, "http://127.0.0.1:15721", &[], None, &[&other]);
        assert_env_str(&projection.exclusive, "ENABLE_TOOL_SEARCH", Some("true"));
        assert_env_str(
            &projection.exclusive,
            "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
            None,
        );
    }

    /// Write `provider`'s proxy contract on top of `live`, the same patch as when entering the
    /// proxy.
    fn takeover(live: &Value, provider: &Provider) -> Value {
        let (projection, _) = claude_contract(provider, "http://127.0.0.1:15721", &[], None, &[]);
        let mut doc = live.clone();
        direct_patch(None, &projection)
            .apply_to(Path::new("settings.json"), &mut doc)
            .expect("apply proxy contract");
        doc
    }

    #[test]
    fn managed_account_claude_takeover_uses_auth_token_placeholder() {
        let mut provider = Provider::with_id(
            "copilot".to_string(),
            "GitHub Copilot".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.githubcopilot.com",
                    "ANTHROPIC_MODEL": "claude-haiku-4.5"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("github_copilot".to_string()),
            ..Default::default()
        });

        let mut live_config = provider.settings_config.clone();
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        assert_eq!(
            env.get("ANTHROPIC_AUTH_TOKEN")
                .and_then(|value| value.as_str()),
            Some(PROXY_TOKEN_PLACEHOLDER)
        );
        assert!(
            env.get("ANTHROPIC_API_KEY").is_none(),
            "API_KEY placeholders trigger Claude Code's custom-key approval prompt (defaults to No), landing users in Not logged in"
        );
    }

    #[test]
    fn managed_account_claude_takeover_sources_copilot_models_from_provider() {
        let mut provider = Provider::with_id(
            "copilot".to_string(),
            "GitHub Copilot".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.githubcopilot.com",
                    "ANTHROPIC_MODEL": "claude-sonnet-4.6",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "claude-haiku-4.5",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "claude-sonnet-4.6",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL": "claude-sonnet-4.6",
                    "CLAUDE_CODE_SUBAGENT_MODEL": "claude-sonnet-4.6[1M]"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("github_copilot".to_string()),
            ..Default::default()
        });

        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://stale.example.com",
                "ANTHROPIC_API_KEY": "stale-key",
                "ANTHROPIC_MODEL": "stale-model",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL": "stale-haiku",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME": "Stale Haiku",
                "ANTHROPIC_DEFAULT_SONNET_MODEL": "stale-sonnet",
                "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME": "Stale Sonnet",
                "ANTHROPIC_DEFAULT_OPUS_MODEL": "stale-opus",
                "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME": "Stale Opus",
                "CLAUDE_CODE_SUBAGENT_MODEL": "stale-subagent"
            }
        });
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        assert_env_str(env, "ANTHROPIC_MODEL", None);
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            Some("claude-haiku-5-5"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
            Some("claude-haiku-4.5"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            Some("claude-sonnet-5"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
            Some("claude-sonnet-4.6"),
        );
        assert_env_str(env, "ANTHROPIC_DEFAULT_OPUS_MODEL", Some("claude-opus-5"));
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
            Some("claude-sonnet-4.6"),
        );
        assert_env_str(
            env,
            "CLAUDE_CODE_SUBAGENT_MODEL",
            Some("claude-sonnet-4.6[1M]"),
        );
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
    }

    #[test]
    fn managed_account_claude_takeover_removes_stale_subagent_model_when_provider_omits_it() {
        let mut provider = Provider::with_id(
            "codex".to_string(),
            "Codex".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "provider-sonnet"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });

        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://stale.example.com",
                "ANTHROPIC_API_KEY": "stale-key",
                "CLAUDE_CODE_SUBAGENT_MODEL": "stale-subagent"
            }
        });
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        assert_env_str(env, "CLAUDE_CODE_SUBAGENT_MODEL", None);
    }

    #[test]
    fn managed_account_claude_takeover_sources_codex_models_from_provider() {
        let mut provider = Provider::with_id(
            "codex".to_string(),
            "Codex".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex",
                    "ANTHROPIC_MODEL": "gpt-5.4",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "gpt-5.4-mini",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gpt-5.4",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL": "gpt-5.4"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });

        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://stale.example.com",
                "ANTHROPIC_AUTH_TOKEN": "stale-token",
                "ANTHROPIC_MODEL": "stale-model",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL": "stale-haiku",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME": "Stale Haiku",
                "ANTHROPIC_DEFAULT_SONNET_MODEL": "stale-sonnet",
                "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME": "Stale Sonnet",
                "ANTHROPIC_DEFAULT_OPUS_MODEL": "stale-opus",
                "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME": "Stale Opus"
            }
        });
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        assert_env_str(env, "ANTHROPIC_MODEL", None);
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            Some("claude-haiku-5-5"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
            Some("gpt-5.4-mini"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            Some("claude-sonnet-5"),
        );
        assert_env_str(env, "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME", Some("gpt-5.4"));
        assert_env_str(env, "ANTHROPIC_DEFAULT_OPUS_MODEL", Some("claude-opus-5"));
        assert_env_str(env, "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME", Some("gpt-5.4"));
        // The Codex family keeps only AUTH_TOKEN; having both keys triggers a Claude Code warning
        // (#4919)
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
    }

    #[test]
    fn managed_account_claude_takeover_codex_injects_auth_token_without_preexisting_key() {
        let mut provider = Provider::with_id(
            "codex".to_string(),
            "Codex".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });

        // Fresh install / hot switch shape: the incoming env has no token key at all.
        let mut live_config = provider.settings_config.clone();
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
    }

    #[test]
    fn managed_account_claude_takeover_xai_keeps_one_auth_key() {
        let mut provider = Provider::with_id(
            "xai".to_string(),
            "xAI".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.x.ai/v1"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("xai_oauth".to_string()),
            ..Default::default()
        });

        let mut live_config = json!({
            "env": {
                "ANTHROPIC_AUTH_TOKEN": "old-token",
                "ANTHROPIC_API_KEY": "old-key",
                "OPENAI_API_KEY": "old-openai-key"
            }
        });
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(Value::as_object)
            .expect("env should exist");
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
        // Claude Code doesn't read this key: it isn't a key field, it belongs to the user, and
        // the contract leaves it alone.
        assert_env_str(env, "OPENAI_API_KEY", Some("old-openai-key"));
    }

    #[test]
    fn managed_account_claude_takeover_codex_by_base_url_keeps_auth_token() {
        // A provider without provider_type meta that is recognized as a managed codex provider by
        // base_url alone must also keep the AUTH_TOKEN placeholder (it shares the same family of
        // checks as strategy selection).
        let provider = Provider::with_id(
            "codex-url-only".to_string(),
            "Codex (URL only)".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex"
                }
            }),
            None,
        );
        assert!(provider.uses_managed_account_auth());
        assert!(!provider.is_codex_oauth());

        let mut live_config = provider.settings_config.clone();
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
    }

    // #4919 reproduction: when switching from a third-party Claude provider (live already has
    // AUTH_TOKEN) to a Codex managed provider, only the AUTH_TOKEN placeholder should be kept and
    // API_KEY must not be written as well.
    #[test]
    fn managed_account_claude_takeover_codex_from_third_party_keeps_single_auth_key() {
        let mut provider = Provider::with_id(
            "codex".to_string(),
            "Codex".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });

        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://api.deepseek.com/anthropic",
                "ANTHROPIC_AUTH_TOKEN": "sk-third-party"
            }
        });
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
    }

    #[test]
    fn managed_account_claude_takeover_copilot_defaults_to_auth_token() {
        let mut provider = Provider::with_id(
            "copilot".to_string(),
            "GitHub Copilot".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.githubcopilot.com"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("github_copilot".to_string()),
            ..Default::default()
        });

        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://stale.example.com",
                "ANTHROPIC_AUTH_TOKEN": "stale-token",
                "ANTHROPIC_API_KEY": "stale-key"
            }
        });
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        // Default Copilot takeover injects AUTH_TOKEN: the API_KEY placeholder
        // triggers Claude Code's custom-key approval prompt (defaults to
        // "No (recommended)"), which lands users in "Not logged in".
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
    }

    #[test]
    fn managed_account_claude_takeover_copilot_honors_api_key_field_choice() {
        let mut provider = Provider::with_id(
            "copilot".to_string(),
            "GitHub Copilot".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.githubcopilot.com"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("github_copilot".to_string()),
            api_key_field: Some("ANTHROPIC_API_KEY".to_string()),
            ..Default::default()
        });

        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://stale.example.com",
                "ANTHROPIC_AUTH_TOKEN": "stale-token"
            }
        });
        live_config = takeover(&live_config, &provider);

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        // Explicit API-key-field choice keeps the API_KEY placeholder to avoid
        // conflicting with the /login-managed key (#1049).
        assert_env_str(env, "ANTHROPIC_API_KEY", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", None);
    }

    #[test]
    fn normal_claude_takeover_without_token_keeps_auth_token_fallback() {
        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://api.example.com",
                "ANTHROPIC_MODEL": "claude-haiku-4.5"
            }
        });

        let plain = Provider::with_id(
            "plain".to_string(),
            "Plain".to_string(),
            live_config.clone(),
            None,
        );
        live_config = takeover(&live_config, &plain);

        assert_eq!(
            live_config
                .get("env")
                .and_then(|env| env.get("ANTHROPIC_AUTH_TOKEN"))
                .and_then(|value| value.as_str()),
            Some(PROXY_TOKEN_PLACEHOLDER)
        );
        assert!(
            live_config
                .get("env")
                .and_then(|env| env.get("ANTHROPIC_API_KEY"))
                .is_none(),
            "non-managed providers should retain the legacy fallback behavior"
        );
    }
}

#[cfg(test)]
mod mode_tests {
    //! Dual-mode acceptance: entering / exiting only touches key fields and exclusive fields;
    //! changing route with an identical contract doesn't touch client files; the proxy route and
    //! the direct pointer are independent; a crash at any step can be completed from pending;
    //! takeover state left by old versions is migrated away at startup.
    use super::*;
    use crate::database::Database;
    use crate::live::engine::DeviceStore;
    use crate::mode::operation::failpoint;
    use crate::mode::stack::StackMemberView;
    use crate::mode::state::{self, Mode};
    use crate::proxy::types::ProxyConfig;
    use crate::services::provider::ProviderService;
    use serde_json::{json, Value};
    use serial_test::serial;
    use std::ffi::OsString;
    use std::fs;
    use std::sync::Arc;
    use tempfile::TempDir;

    struct Home {
        dir: TempDir,
        saved: Vec<(&'static str, Option<OsString>)>,
    }

    impl Home {
        fn new() -> Self {
            let dir = TempDir::new().expect("temp home");
            let saved = ["HOME", "USERPROFILE", "CC_SWITCH_TEST_HOME"]
                .into_iter()
                .map(|key| {
                    let old = std::env::var_os(key);
                    std::env::set_var(key, dir.path());
                    (key, old)
                })
                .collect();
            crate::settings::reload_settings().expect("reload settings");
            Self { dir, saved }
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            for (key, old) in self.saved.drain(..) {
                match old {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
            let _ = crate::settings::reload_settings();
        }
    }

    fn claude(id: &str, url: &str, extra: Value) -> Provider {
        let mut env = json!({
            "ANTHROPIC_BASE_URL": url,
            "ANTHROPIC_AUTH_TOKEN": format!("sk-{id}"),
            "ANTHROPIC_MODEL": "claude-sonnet-4-6"
        });
        if let Some(extra) = extra.as_object() {
            for (key, value) in extra {
                env[key] = value.clone();
            }
        }
        Provider::with_id(
            id.to_string(),
            id.to_uppercase(),
            json!({ "env": env }),
            None,
        )
    }

    async fn state_with(app: AppType, rows: &[Provider], current: &str) -> AppState {
        let db = Arc::new(Database::memory().expect("memory db"));
        for row in rows {
            db.save_provider(app.as_str(), row).expect("save provider");
        }
        db.set_current_provider(app.as_str(), current)
            .expect("set current");
        crate::settings::set_current_provider(&app, Some(current)).expect("local current");
        db.update_proxy_config(ProxyConfig {
            listen_port: 0,
            ..Default::default()
        })
        .await
        .expect("ephemeral port");
        AppState::new(db)
    }

    fn settings_path() -> std::path::PathBuf {
        crate::config::get_claude_settings_path()
    }

    fn seed_settings(text: &str) {
        let path = settings_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn settings() -> Value {
        serde_json::from_slice(&fs::read(settings_path()).unwrap()).unwrap()
    }

    fn mode(app: &AppType) -> ModeState {
        state::mode_state(&DeviceStore::for_device(), app.as_str()).unwrap()
    }

    fn in_use(state: &AppState, app: &AppType) -> Option<String> {
        current::provider_for(&state.db, app, Purpose::InUse).unwrap()
    }

    fn direct(state: &AppState, app: &AppType) -> Option<String> {
        current::provider_for(&state.db, app, Purpose::Direct).unwrap()
    }

    const USER_SETTINGS: &str = r#"{
  "hooks": {
    "Stop": []
  },
  "env": {
    "ANTHROPIC_BASE_URL": "https://a.example",
    "ANTHROPIC_AUTH_TOKEN": "sk-a",
    "ANTHROPIC_MODEL": "claude-sonnet-4-6",
    "DISABLE_TELEMETRY": "1"
  },
  "permissions": {
    "allow": [
      "Bash"
    ]
  }
}
"#;

    /// After returning to direct: values are the same as in the user's original file; the order of
    /// non-key fields is unchanged (key fields may move to the end).
    fn assert_back_to_user_settings() {
        let original: Value = serde_json::from_str(USER_SETTINGS).unwrap();
        let live = settings();
        assert_eq!(live, original);
        let keys = |value: &Value| -> Vec<String> {
            value
                .as_object()
                .unwrap()
                .keys()
                .filter(|key| !crate::live::floor::claude_floor_env(key))
                .cloned()
                .collect()
        };
        assert_eq!(keys(&live), keys(&original));
        assert_eq!(keys(&live["env"]), keys(&original["env"]));
    }

    #[tokio::test]
    #[serial]
    async fn entering_and_leaving_proxy_mode_only_touches_key_and_exclusive_fields() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(
            AppType::Claude,
            &[claude("a", "https://a.example", json!({}))],
            "a",
        )
        .await;

        enter(&state, &AppType::Claude, false).await.expect("enter");
        let proxy_url = state.proxy_service.build_proxy_urls().await.unwrap().0;
        let live = settings();
        assert_eq!(live["env"]["ANTHROPIC_BASE_URL"], proxy_url.as_str());
        assert_eq!(live["env"]["ANTHROPIC_AUTH_TOKEN"], PROXY_TOKEN_PLACEHOLDER);
        assert_eq!(
            live["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"],
            "claude-sonnet-5"
        );
        assert!(live["env"].get("ANTHROPIC_MODEL").is_none());
        assert_eq!(live["env"]["DISABLE_TELEMETRY"], "1");
        assert_eq!(live["hooks"], json!({ "Stop": [] }));
        let entered = mode(&AppType::Claude);
        assert_eq!(entered.mode, Some(Mode::Proxy));
        assert!(entered.attached);
        assert_eq!(entered.proxy_route.as_deref(), Some("a"));
        assert!(entered.contract.is_some());
        assert!(
            state.db.get_proxy_flags_sync("claude").0,
            "enabled mirrors the mode"
        );

        exit(&state, &AppType::Claude).await.expect("exit");
        assert_back_to_user_settings();
        // The first write may move key fields around; round trips after that are byte-stable.
        let settled = fs::read(settings_path()).unwrap();
        enter(&state, &AppType::Claude, false)
            .await
            .expect("enter again");
        exit(&state, &AppType::Claude).await.expect("exit again");
        assert_eq!(fs::read(settings_path()).unwrap(), settled);
        let left = mode(&AppType::Claude);
        assert_eq!(left.mode, Some(Mode::Direct));
        assert_eq!(left.proxy_route.as_deref(), Some("a"), "the route is kept");
        assert!(!state.db.get_proxy_flags_sync("claude").0);
        assert!(!state.proxy_service.is_running().await);
    }

    #[tokio::test]
    #[serial]
    async fn a_route_switch_with_the_same_contract_leaves_the_client_file_alone() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(
            AppType::Claude,
            &[
                claude("a", "https://a.example", json!({})),
                claude("b", "https://b.example", json!({})),
            ],
            "a",
        )
        .await;
        enter(&state, &AppType::Claude, false).await.expect("enter");
        let before = fs::read(settings_path()).unwrap();
        let mtime = fs::metadata(settings_path()).unwrap().modified().unwrap();

        // With an identical contract the client files are neither read nor written: even with
        // read permission removed, the route change still succeeds.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(settings_path(), fs::Permissions::from_mode(0o000)).unwrap();
        }
        ProviderService::switch(&state, AppType::Claude, "b").expect("switch route");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(settings_path(), fs::Permissions::from_mode(0o600)).unwrap();
        }

        assert_eq!(fs::read(settings_path()).unwrap(), before);
        assert_eq!(
            fs::metadata(settings_path()).unwrap().modified().unwrap(),
            mtime
        );
        assert_eq!(in_use(&state, &AppType::Claude).as_deref(), Some("b"));
        assert_eq!(direct(&state, &AppType::Claude).as_deref(), Some("a"));

        exit(&state, &AppType::Claude).await.expect("exit");
        assert_eq!(settings()["env"]["ANTHROPIC_BASE_URL"], "https://a.example");
    }

    #[tokio::test]
    #[serial]
    async fn the_route_providers_exclusive_fields_follow_the_contract() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(
            AppType::Claude,
            &[
                claude("a", "https://a.example", json!({})),
                claude(
                    "deepseek",
                    "https://deepseek.example",
                    json!({ "CLAUDE_CODE_DISABLE_ARTIFACT": "1" }),
                ),
            ],
            "a",
        )
        .await;
        enter(&state, &AppType::Claude, false).await.expect("enter");
        ProviderService::switch(&state, AppType::Claude, "deepseek").expect("switch route");
        assert_eq!(settings()["env"]["CLAUDE_CODE_DISABLE_ARTIFACT"], "1");
        assert_eq!(
            mode(&AppType::Claude).contract.unwrap().exclusive["CLAUDE_CODE_DISABLE_ARTIFACT"],
            "1"
        );

        exit(&state, &AppType::Claude).await.expect("exit");
        assert!(
            settings()["env"]
                .get("CLAUDE_CODE_DISABLE_ARTIFACT")
                .is_none(),
            "the direct provider does not need it, so leaving proxy mode removes it"
        );
        assert_back_to_user_settings();
    }

    #[tokio::test]
    #[serial]
    async fn the_proxy_route_is_independent_of_the_direct_pointer() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(
            AppType::Claude,
            &[
                claude("a", "https://a.example", json!({})),
                claude("b", "https://b.example", json!({})),
            ],
            "a",
        )
        .await;
        enter(&state, &AppType::Claude, false).await.expect("enter");
        ProviderService::switch(&state, AppType::Claude, "b").expect("route to b");
        exit(&state, &AppType::Claude).await.expect("exit");
        assert_eq!(in_use(&state, &AppType::Claude).as_deref(), Some("a"));

        enter(&state, &AppType::Claude, false)
            .await
            .expect("enter again");
        assert_eq!(in_use(&state, &AppType::Claude).as_deref(), Some("b"));

        // Quit MultiClaude and start it again: detach writes back direct, startup attaches
        // according to the saved route.
        detach_all(&state).await;
        assert!(!mode(&AppType::Claude).attached);
        assert_eq!(settings()["env"]["ANTHROPIC_BASE_URL"], "https://a.example");
        startup(&state).await;
        let restarted = mode(&AppType::Claude);
        assert!(restarted.attached);
        assert_eq!(restarted.proxy_route.as_deref(), Some("b"));
        assert_eq!(
            settings()["env"]["ANTHROPIC_AUTH_TOKEN"],
            PROXY_TOKEN_PLACEHOLDER
        );
        exit(&state, &AppType::Claude).await.expect("exit");
    }

    /// Saving the current provider must wait until entering the proxy has finished writing the
    /// contract, then be handled according to proxy mode; the direct mode read before entering
    /// must not be used to write key fields back into live.
    #[tokio::test(flavor = "multi_thread")]
    #[serial]
    async fn saving_the_current_provider_waits_for_entering_proxy_mode() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state: &'static AppState = Box::leak(Box::new(
            state_with(
                AppType::Claude,
                &[claude("a", "https://a.example", json!({}))],
                "a",
            )
            .await,
        ));

        let guard = lock_settled(state, &AppType::Claude).await.unwrap();
        let updater = std::thread::spawn(move || {
            ProviderService::update(
                state,
                AppType::Claude,
                None,
                claude("a", "https://a2.example", json!({})),
            )
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!updater.is_finished(), "the save waits for the switch lock");
        assert_eq!(settings()["env"]["ANTHROPIC_BASE_URL"], "https://a.example");

        enter_locked(state, &AppType::Claude, op::ENTER, Some(false), None)
            .await
            .expect("enter");
        drop(guard);
        tokio::task::spawn_blocking(move || updater.join())
            .await
            .unwrap()
            .unwrap()
            .expect("save");

        let proxy_url = state.proxy_service.build_proxy_urls().await.unwrap().0;
        let live = settings();
        assert_eq!(live["env"]["ANTHROPIC_BASE_URL"], proxy_url.as_str());
        assert_eq!(live["env"]["ANTHROPIC_AUTH_TOKEN"], PROXY_TOKEN_PLACEHOLDER);

        exit(state, &AppType::Claude).await.expect("exit");
        assert_eq!(
            settings()["env"]["ANTHROPIC_BASE_URL"],
            "https://a2.example",
            "the saved row is what leaving proxy mode writes back"
        );

        // Syncing the current provider (import, cloud sync, universal provider) likewise waits
        // for entering the proxy to finish writing.
        let guard = lock_settled(state, &AppType::Claude).await.unwrap();
        let syncer = std::thread::spawn(move || {
            ProviderService::sync_current_provider_for_app(state, AppType::Claude)
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!syncer.is_finished(), "the sync waits for the switch lock");
        enter_locked(state, &AppType::Claude, op::ENTER, Some(false), None)
            .await
            .expect("enter");
        drop(guard);
        tokio::task::spawn_blocking(move || syncer.join())
            .await
            .unwrap()
            .unwrap()
            .expect("sync");
        assert_eq!(
            settings()["env"]["ANTHROPIC_AUTH_TOKEN"],
            PROXY_TOKEN_PLACEHOLDER
        );
        exit(state, &AppType::Claude).await.expect("exit");
    }

    /// When the previous operation can't be completed (here, settling the state fails), saving in
    /// the editor is rejected outright and the row is untouched. Otherwise it would judge "b is
    /// not the current provider" from the pointer before completion and only save the row, and
    /// once that operation completed and b became current, live would hold its old key.
    #[tokio::test]
    #[serial]
    async fn nothing_is_saved_while_the_previous_write_cannot_be_finished() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(
            AppType::Claude,
            &[
                claude("a", "https://a.example", json!({})),
                claude("b", "https://b.example", json!({})),
            ],
            "a",
        )
        .await;
        failpoint::crash_at(Some("published:0"));
        let interrupted = ProviderService::switch(&state, AppType::Claude, "b");
        failpoint::crash_at(None);
        assert!(interrupted.is_err());

        let mut row = state.db.get_provider_by_id("b", "claude").unwrap().unwrap();
        let base =
            ProviderService::editor_view(&state, AppType::Claude, &row.settings_config, None)
                .expect("view")
                .settings;
        let mut edited = base.clone();
        edited["env"]["ANTHROPIC_AUTH_TOKEN"] = json!("sk-b-new");
        row.settings_config = edited;
        failpoint::crash_at(Some("recover:target"));
        let refused = ProviderService::update_from_editor(
            &state,
            AppType::Claude,
            None,
            row,
            Some(crate::services::provider::EditorSave {
                base,
                draft: None,
                on_conflict: Default::default(),
            }),
        );
        failpoint::crash_at(None);
        let error = refused.expect_err("refused while unsettled");
        assert!(error.to_string().contains("补不完"), "{error}");
        let b_token = |state: &AppState| {
            state
                .db
                .get_provider_by_id("b", "claude")
                .unwrap()
                .unwrap()
                .settings_config["env"]["ANTHROPIC_AUTH_TOKEN"]
                .clone()
        };
        assert_eq!(b_token(&state), "sk-b", "the row is untouched");

        crate::mode::operation::recover_on_startup(&state.db);
        assert_eq!(direct(&state, &AppType::Claude).as_deref(), Some("b"));
        assert_eq!(settings()["env"]["ANTHROPIC_AUTH_TOKEN"], b_token(&state));
    }

    #[tokio::test]
    #[serial]
    async fn failover_moves_the_route_without_writing_client_files() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(
            AppType::Claude,
            &[
                claude("a", "https://a.example", json!({})),
                claude(
                    "b",
                    "https://b.example",
                    json!({ "CLAUDE_CODE_DISABLE_ARTIFACT": "1" }),
                ),
            ],
            "a",
        )
        .await;
        enter(&state, &AppType::Claude, false).await.expect("enter");
        let before = fs::read(settings_path()).unwrap();

        assert!(record_failover_route(&state, &AppType::Claude, "b")
            .await
            .expect("record failover"));
        assert_eq!(fs::read(settings_path()).unwrap(), before);
        assert_eq!(in_use(&state, &AppType::Claude).as_deref(), Some("b"));
        assert_eq!(direct(&state, &AppType::Claude).as_deref(), Some("a"));
        exit(&state, &AppType::Claude).await.expect("exit");
    }

    #[tokio::test]
    #[serial]
    async fn a_crash_at_any_step_is_finished_or_discarded_on_startup() {
        for (point, expect_proxy) in [("pending", false), ("published:0", true), ("target", true)] {
            let _home = Home::new();
            seed_settings(USER_SETTINGS);
            let state = state_with(
                AppType::Claude,
                &[claude("a", "https://a.example", json!({}))],
                "a",
            )
            .await;
            failpoint::crash_at(Some(point));
            let result = enter(&state, &AppType::Claude, false).await;
            failpoint::crash_at(None);
            assert!(result.is_err(), "{point}");

            crate::mode::operation::recover_on_startup(&state.db);
            let recovered = mode(&AppType::Claude);
            let live = settings();
            let live_is_proxy = live["env"]["ANTHROPIC_AUTH_TOKEN"] == PROXY_TOKEN_PLACEHOLDER;
            assert_eq!(recovered.is_proxy(), expect_proxy, "{point}");
            assert_eq!(recovered.attached, expect_proxy, "{point}");
            assert_eq!(live_is_proxy, expect_proxy, "{point}: file and state agree");
            assert_eq!(
                state.db.get_proxy_flags_sync("claude").0,
                expect_proxy,
                "{point}"
            );
            assert!(state::pending(&DeviceStore::for_device(), "claude")
                .unwrap()
                .is_none());
            if !expect_proxy {
                assert_eq!(fs::read_to_string(settings_path()).unwrap(), USER_SETTINGS);
            }
            if state.proxy_service.is_running().await {
                state.proxy_service.stop().await.unwrap();
            }
        }
    }

    #[tokio::test]
    #[serial]
    async fn a_crash_while_leaving_proxy_mode_is_finished_on_startup() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(
            AppType::Claude,
            &[claude("a", "https://a.example", json!({}))],
            "a",
        )
        .await;
        enter(&state, &AppType::Claude, false).await.expect("enter");
        failpoint::crash_at(Some("published:0"));
        let result = exit(&state, &AppType::Claude).await;
        failpoint::crash_at(None);
        assert!(result.is_err());

        crate::mode::operation::recover_on_startup(&state.db);
        assert_eq!(mode(&AppType::Claude).mode, Some(Mode::Direct));
        assert_back_to_user_settings();
        if state.proxy_service.is_running().await {
            state.proxy_service.stop().await.unwrap();
        }
    }

    #[tokio::test]
    #[serial]
    async fn startup_moves_legacy_takeover_state_over_to_the_modes() {
        for enabled in [true, false] {
            let home = Home::new();
            seed_settings(
                r#"{"env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:15721","ANTHROPIC_AUTH_TOKEN":"PROXY_MANAGED"},"hooks":{}}"#,
            );
            let state = state_with(
                AppType::Claude,
                &[claude("a", "https://a.example", json!({}))],
                "a",
            )
            .await;
            state
                .db
                .save_live_backup(
                    "claude",
                    r#"{"env":{"ANTHROPIC_BASE_URL":"https://stale.example"}}"#,
                )
                .await
                .unwrap();
            state
                .db
                .set_proxy_flags_sync("claude", enabled, false)
                .unwrap();

            startup(&state).await;

            assert!(
                state.db.get_live_backup("claude").await.unwrap().is_none(),
                "the old version would replay a leftover backup row after a downgrade"
            );
            let drained = home
                .dir
                .path()
                .join(crate::config::APP_CONFIG_DIR_NAME)
                .join("backups")
                .join("proxy-live-backup");
            assert_eq!(
                fs::read_dir(&drained).unwrap().count(),
                1,
                "kept aside as a file"
            );
            let migrated = mode(&AppType::Claude);
            let live = settings();
            assert_eq!(live["hooks"], json!({}));
            if enabled {
                assert!(migrated.is_proxy() && migrated.attached);
                let proxy_url = state.proxy_service.build_proxy_urls().await.unwrap().0;
                assert_eq!(live["env"]["ANTHROPIC_BASE_URL"], proxy_url.as_str());
                exit(&state, &AppType::Claude).await.unwrap();
            } else {
                assert_eq!(migrated.mode, Some(Mode::Direct));
                assert_eq!(live["env"]["ANTHROPIC_BASE_URL"], "https://a.example");
                assert_eq!(live["env"]["ANTHROPIC_AUTH_TOKEN"], "sk-a");
                assert!(!state.proxy_service.is_running().await);
            }
        }
    }

    #[tokio::test]
    #[serial]
    async fn gemini_proxy_contract_keeps_the_other_env_lines() {
        let _home = Home::new();
        let env_path = crate::gemini_config::get_gemini_env_path();
        fs::create_dir_all(env_path.parent().unwrap()).unwrap();
        fs::write(
            &env_path,
            "# my notes\nGEMINI_SANDBOX=true\nGEMINI_API_KEY=real-key\nGOOGLE_GEMINI_BASE_URL=https://g.example\n",
        )
        .unwrap();
        let row = Provider::with_id(
            "g".to_string(),
            "G".to_string(),
            json!({ "env": {
                "GEMINI_API_KEY": "real-key",
                "GOOGLE_GEMINI_BASE_URL": "https://g.example"
            }}),
            None,
        );
        let state = state_with(AppType::Gemini, &[row], "g").await;

        enter(&state, &AppType::Gemini, false).await.expect("enter");
        let proxy_url = state.proxy_service.build_proxy_urls().await.unwrap().0;
        assert_eq!(
            fs::read_to_string(&env_path).unwrap(),
            format!(
                "# my notes\nGEMINI_SANDBOX=true\nGEMINI_API_KEY=PROXY_MANAGED\nGOOGLE_GEMINI_BASE_URL={proxy_url}\n"
            )
        );
        exit(&state, &AppType::Gemini).await.expect("exit");
        let text = fs::read_to_string(&env_path).unwrap();
        assert!(text.contains("GEMINI_API_KEY=real-key"), "{text}");
        assert!(!text.contains("PROXY_MANAGED"), "{text}");
    }

    /// The proxy port changed: rewriting one app fails (unparseable config file), the other
    /// attached apps are still rewritten with the new address, and the failed app appears in the
    /// error.
    #[tokio::test]
    #[serial]
    async fn a_new_proxy_address_reaches_every_app_even_if_one_fails() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        seed_gemini(
            "GEMINI_API_KEY=real-key\nGOOGLE_GEMINI_BASE_URL=https://g.example\n",
            "{}",
        );
        let state = state_with(
            AppType::Claude,
            &[claude("a", "https://a.example", json!({}))],
            "a",
        )
        .await;
        let row = gemini(
            "g",
            json!({ "GEMINI_API_KEY": "real-key", "GOOGLE_GEMINI_BASE_URL": "https://g.example" }),
            json!({}),
        );
        state.db.save_provider("gemini", &row).unwrap();
        state.db.set_current_provider("gemini", "g").unwrap();
        crate::settings::set_current_provider(&AppType::Gemini, Some("g")).unwrap();
        enter(&state, &AppType::Claude, false)
            .await
            .expect("enter claude");
        enter(&state, &AppType::Gemini, false)
            .await
            .expect("enter gemini");
        let old_url = state.proxy_service.build_proxy_urls().await.unwrap().0;

        fs::write(settings_path(), "not json").unwrap();
        let mut config = state.db.get_proxy_config().await.unwrap();
        config.listen_port = 0;
        assert!(state.proxy_service.update_config(&config).await.unwrap());
        let new_url = state.proxy_service.build_proxy_urls().await.unwrap().0;
        assert_ne!(new_url, old_url);

        let error = resync_routes(&state).await.expect_err("claude fails");
        assert!(error.starts_with("claude:"), "{error}");
        assert!(
            gemini_env().contains(&format!("GOOGLE_GEMINI_BASE_URL={new_url}\n")),
            "{}",
            gemini_env()
        );
        state.proxy_service.stop().await.unwrap();
    }

    /// The client address is stored in the local settings.json, not in the database that syncs to
    /// other devices; on save, clients attached to routing are rewritten, and if the first rewrite
    /// fails, fixing the client file and saving again unchanged is the retry.
    #[tokio::test]
    #[serial]
    async fn saving_the_client_host_rewrites_routed_clients_and_retries_on_the_same_value() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(
            AppType::Claude,
            &[claude("a", "https://a.example", json!({}))],
            "a",
        )
        .await;
        enter(&state, &AppType::Claude, false)
            .await
            .expect("enter claude");
        let routed = fs::read_to_string(settings_path()).unwrap();

        fs::write(settings_path(), "not json").unwrap();
        crate::commands::save_proxy_client_host(&state, " 172.25.144.1 ")
            .await
            .expect_err("claude settings unreadable");
        assert_eq!(
            crate::settings::get_proxy_client_host().as_deref(),
            Some("172.25.144.1")
        );
        let snapshot = state.db.export_sql_string_for_sync().unwrap();
        assert!(!snapshot.contains("172.25.144.1"));

        fs::write(settings_path(), &routed).unwrap();
        crate::commands::save_proxy_client_host(&state, "172.25.144.1")
            .await
            .expect("retry the same save");
        let settings = fs::read_to_string(settings_path()).unwrap();
        assert!(settings.contains("http://172.25.144.1:"), "{settings}");
        assert!(
            crate::claude_desktop_config::proxy_gateway_base_url_from_db(&state.db)
                .unwrap()
                .starts_with("http://172.25.144.1:")
        );

        crate::commands::save_proxy_client_host(&state, "")
            .await
            .expect("clear the client host");
        assert_eq!(crate::settings::get_proxy_client_host(), None);
        let settings = fs::read_to_string(settings_path()).unwrap();
        assert!(settings.contains("http://127.0.0.1:"), "{settings}");
        state.proxy_service.stop().await.unwrap();
    }

    #[tokio::test]
    #[serial]
    async fn codex_routes_between_official_and_third_party_contracts() {
        let _home = Home::new();
        let native_auth = json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": "native-id",
                "access_token": "native-access",
                "refresh_token": "native-refresh",
                "account_id": "acct-native"
            },
            "last_refresh": "2026-01-01T00:00:00Z"
        });
        crate::codex_config::write_codex_live_atomic(&native_auth, Some("model = \"gpt-5.4\"\n"))
            .unwrap();
        let mut official = Provider::with_id(
            crate::database::CODEX_OFFICIAL_PROVIDER_ID.to_string(),
            "OpenAI Official".to_string(),
            json!({ "auth": {}, "config": "model = \"gpt-5.4\"\n" }),
            None,
        );
        official.category = Some("official".to_string());
        let relay = Provider::with_id(
            "relay".to_string(),
            "Relay".to_string(),
            json!({
                "auth": { "OPENAI_API_KEY": "sk-relay" },
                "config": "model_provider = \"custom\"\nmodel = \"gpt-5.4\"\n\n[model_providers.custom]\nname = \"custom\"\nbase_url = \"https://relay.example/v1\"\nwire_api = \"responses\"\n"
            }),
            None,
        );
        crate::settings::update_settings(crate::settings::AppSettings {
            preserve_codex_official_auth_on_switch: true,
            ..Default::default()
        })
        .unwrap();
        let state = state_with(AppType::Codex, &[official.clone(), relay], "relay").await;
        // Direct on a relay: config.toml is the relay's, auth.json keeps the native login.
        ProviderService::switch(&state, AppType::Codex, "relay").expect("direct relay");
        let config_path = crate::codex_config::get_codex_config_path();
        let auth_path = crate::codex_config::get_codex_auth_path();
        let auth = || -> Value { crate::config::read_json_file(&auth_path).unwrap() };

        enter(&state, &AppType::Codex, false).await.expect("enter");
        let third_party = fs::read_to_string(&config_path).unwrap();
        assert!(
            third_party.contains(PROXY_TOKEN_PLACEHOLDER),
            "{third_party}"
        );
        assert_eq!(
            auth(),
            native_auth,
            "the third-party contract never writes auth.json"
        );
        let relay_row = state
            .db
            .get_provider_by_id("relay", "codex")
            .unwrap()
            .unwrap();
        assert!(
            !relay_row
                .settings_config
                .to_string()
                .contains("native-access"),
            "backfilling on enter must not copy the ChatGPT login into a third-party row: {}",
            relay_row.settings_config
        );

        ProviderService::switch(&state, AppType::Codex, &official.id).expect("route to official");
        let official_contract = fs::read_to_string(&config_path).unwrap();
        let doc: toml::Table = toml::from_str(&official_contract).unwrap();
        // Same session bucket as official direct (the built-in openai): don't write a route
        // selection, redirect at the top level to the proxy, and the client brings its own login.
        assert!(doc.get("model_provider").is_none(), "{official_contract}");
        let base_url = doc["openai_base_url"].as_str().unwrap();
        assert!(
            base_url.starts_with("http://127.0.0.1:") && base_url.ends_with("/v1"),
            "{official_contract}"
        );
        assert!(
            doc["model_providers"].get("cc-switch-official").is_none(),
            "{official_contract}"
        );
        assert!(state
            .proxy_service
            .live_has_proxy_placeholder(&AppType::Codex));
        // The custom table left by third-party routing is changed to a dormant shape: pointing at
        // the local proxy with only a placeholder key.
        let dormant = &doc["model_providers"]["custom"];
        assert_eq!(
            dormant["experimental_bearer_token"].as_str(),
            Some(PROXY_TOKEN_PLACEHOLDER)
        );
        assert!(dormant.get("requires_openai_auth").is_none());
        assert!(!official_contract.contains("sk-relay"));
        assert_eq!(auth(), native_auth);

        ProviderService::switch(&state, AppType::Codex, "relay").expect("route back");
        let third_party = fs::read_to_string(&config_path).unwrap();
        assert!(third_party.contains(PROXY_TOKEN_PLACEHOLDER));
        assert!(!third_party.contains("openai_base_url"), "{third_party}");
        exit(&state, &AppType::Codex).await.expect("exit");
        assert_eq!(auth(), native_auth);
        assert!(!state
            .proxy_service
            .live_has_proxy_placeholder(&AppType::Codex));
    }

    /// With official as the route, sessions fall into the same bucket as official direct: entering
    /// and leaving the proxy doesn't change the provider id Codex has selected.
    #[tokio::test]
    #[serial]
    async fn codex_official_route_keeps_the_direct_session_bucket() {
        for unified in [false, true] {
            let _home = Home::new();
            let native_auth = json!({
                "auth_mode": "chatgpt",
                "OPENAI_API_KEY": null,
                "tokens": {
                    "id_token": "native-id",
                    "access_token": "native-access",
                    "refresh_token": "native-refresh",
                    "account_id": "acct-native"
                },
                "last_refresh": "2026-01-01T00:00:00Z"
            });
            crate::codex_config::write_codex_live_atomic(
                &native_auth,
                Some("model = \"gpt-5.4\"\n"),
            )
            .unwrap();
            let mut official = Provider::with_id(
                crate::database::CODEX_OFFICIAL_PROVIDER_ID.to_string(),
                "OpenAI Official".to_string(),
                json!({ "auth": {}, "config": "model = \"gpt-5.4\"\n" }),
                None,
            );
            official.category = Some("official".to_string());
            crate::settings::update_settings(crate::settings::AppSettings {
                preserve_codex_official_auth_on_switch: true,
                unify_codex_session_history: unified,
                ..Default::default()
            })
            .unwrap();
            let state = state_with(AppType::Codex, &[official.clone()], &official.id).await;
            ProviderService::switch(&state, AppType::Codex, &official.id).expect("direct official");
            let config_path = crate::codex_config::get_codex_config_path();
            let selector = || -> Option<String> {
                let text = fs::read_to_string(&config_path).unwrap();
                let doc: toml::Table = toml::from_str(&text).unwrap();
                doc.get("model_provider")
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
            };
            let bucket = if unified {
                Some("custom".to_string())
            } else {
                None
            };
            assert_eq!(selector(), bucket, "direct, unified={unified}");

            enter(&state, &AppType::Codex, false).await.expect("enter");
            let contract = fs::read_to_string(&config_path).unwrap();
            assert_eq!(selector(), bucket, "proxy, unified={unified}: {contract}");
            let doc: toml::Table = toml::from_str(&contract).unwrap();
            if unified {
                assert!(doc.get("openai_base_url").is_none(), "{contract}");
                let mirror = &doc["model_providers"]["custom"];
                assert_eq!(mirror["name"].as_str(), Some("OpenAI"));
                assert_eq!(mirror["requires_openai_auth"].as_bool(), Some(true));
                assert_eq!(mirror["supports_websockets"].as_bool(), Some(false));
                assert!(mirror.get("experimental_bearer_token").is_none());
                assert!(
                    mirror["base_url"].as_str().unwrap().ends_with("/v1"),
                    "{contract}"
                );
            } else {
                assert!(doc["openai_base_url"].as_str().is_some(), "{contract}");
                assert!(doc.get("model_providers").is_none(), "{contract}");
            }
            assert!(state
                .proxy_service
                .live_has_proxy_placeholder(&AppType::Codex));
            assert_eq!(
                crate::config::read_json_file::<Value>(&crate::codex_config::get_codex_auth_path())
                    .unwrap(),
                native_auth
            );

            exit(&state, &AppType::Codex).await.expect("exit");
            let restored = fs::read_to_string(&config_path).unwrap();
            assert_eq!(selector(), bucket, "exit, unified={unified}: {restored}");
            assert!(!restored.contains("openai_base_url"), "{restored}");
            assert!(!state
                .proxy_service
                .live_has_proxy_placeholder(&AppType::Codex));
        }
    }

    // ---------- Codex: replace only key fields ----------

    fn codex_row(id: &str, url: &str, extra: &str) -> Provider {
        Provider::with_id(
            id.to_string(),
            id.to_uppercase(),
            json!({
                "auth": { "OPENAI_API_KEY": format!("sk-{id}") },
                "config": format!(
                    "model_provider = \"{id}\"\nmodel = \"gpt-{id}\"\n{extra}\n[model_providers.{id}]\nname = \"{id}\"\nbase_url = \"{url}\"\nwire_api = \"responses\"\n"
                ),
            }),
            None,
        )
    }

    fn codex_official() -> Provider {
        let mut official = Provider::with_id(
            crate::database::CODEX_OFFICIAL_PROVIDER_ID.to_string(),
            "OpenAI Official".to_string(),
            json!({ "auth": {}, "config": "" }),
            None,
        );
        official.category = Some("official".to_string());
        official
    }

    fn codex_config_path() -> std::path::PathBuf {
        crate::codex_config::get_codex_config_path()
    }

    fn codex_auth_path() -> std::path::PathBuf {
        crate::codex_config::get_codex_auth_path()
    }

    fn seed_codex(config: &str, auth: Option<&Value>) {
        let path = codex_config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, config).unwrap();
        match auth {
            Some(auth) => fs::write(codex_auth_path(), auth.to_string()).unwrap(),
            None => {
                let _ = fs::remove_file(codex_auth_path());
            }
        }
    }

    fn codex_text() -> String {
        fs::read_to_string(codex_config_path()).unwrap()
    }

    fn codex_doc() -> toml::Table {
        toml::from_str(&codex_text()).unwrap()
    }

    fn set_preservation(on: bool) {
        crate::settings::update_settings(crate::settings::AppSettings {
            preserve_codex_official_auth_on_switch: on,
            ..Default::default()
        })
        .unwrap();
    }

    fn chatgpt_login(account: &str) -> Value {
        json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": "id",
                "access_token": format!("access-{account}"),
                "refresh_token": format!("refresh-{account}"),
                "account_id": account
            },
            "last_refresh": "2026-09-01T00:00:00Z"
        })
    }

    /// Everything in live apart from A's key fields belongs to the user and to Codex.
    const CODEX_USER_LIVE: &str = r#"# 用户的注释
approval_policy = "on-request"
model_provider = "custom"
model = "gpt-a"
model_context_window = 200000

[projects."/work"]
trust_level = "trusted"

[agents]
default_subagent_model = "gpt-a-mini"
max_threads = 4

[model_providers.custom]
name = "a"
base_url = "https://a.example/v1"
wire_api = "responses"
experimental_bearer_token = "sk-a"

[model_providers.ollama_local]
name = "Ollama"
base_url = "http://localhost:11434/v1"

[mcp_servers.fs]
command = "fs-server"
"#;

    fn codex_a_b() -> [Provider; 2] {
        [
            codex_row(
                "a",
                "https://a.example/v1",
                "model_context_window = 200000\n[agents]\ndefault_subagent_model = \"gpt-a-mini\"\n",
            ),
            codex_row("b", "https://b.example/v1", ""),
        ]
    }

    /// The part outside the key fields (the user's tables, comments, MCP, project trust).
    fn codex_user_parts(text: &str) -> Vec<&str> {
        [
            "# 用户的注释",
            "approval_policy = \"on-request\"",
            "[projects.\"/work\"]",
            "max_threads = 4",
            "[model_providers.ollama_local]",
            "[mcp_servers.fs]",
        ]
        .into_iter()
        .filter(|part| text.contains(part))
        .collect()
    }

    #[tokio::test]
    #[serial]
    async fn codex_direct_switch_replaces_only_key_fields_and_round_trips() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(CODEX_USER_LIVE, None);
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;

        ProviderService::switch(&state, AppType::Codex, "b").expect("switch to b");
        let on_b = codex_text();
        let doc = codex_doc();
        assert_eq!(doc["model_provider"].as_str(), Some("custom"));
        assert_eq!(doc["model"].as_str(), Some("gpt-b"));
        let route = &doc["model_providers"]["custom"];
        assert_eq!(route["base_url"].as_str(), Some("https://b.example/v1"));
        assert_eq!(route["experimental_bearer_token"].as_str(), Some("sk-b"));
        assert!(!on_b.contains("sk-a"), "A's key is gone: {on_b}");
        // The exclusive fields A brought in (with unmodified values) are deleted; for the model
        // name nested in [agents], only that one key is deleted.
        assert!(doc.get("model_context_window").is_none(), "{on_b}");
        assert!(doc["agents"].get("default_subagent_model").is_none());
        assert_eq!(doc["agents"]["max_threads"].as_integer(), Some(4));
        assert_eq!(codex_user_parts(&on_b).len(), 6, "{on_b}");

        ProviderService::switch(&state, AppType::Codex, "a").expect("back to a");
        let on_a = codex_text();
        let doc = codex_doc();
        assert_eq!(doc["model"].as_str(), Some("gpt-a"));
        assert_eq!(doc["model_context_window"].as_integer(), Some(200000));
        assert_eq!(
            doc["agents"]["default_subagent_model"].as_str(),
            Some("gpt-a-mini")
        );
        assert_eq!(codex_user_parts(&on_a).len(), 6, "{on_a}");

        // Bytes are stable on the second round trip.
        ProviderService::switch(&state, AppType::Codex, "b").expect("to b again");
        assert_eq!(codex_text(), on_b);
        ProviderService::switch(&state, AppType::Codex, "a").expect("to a again");
        assert_eq!(codex_text(), on_a);
    }

    /// The model catalog pointer specified in a row goes with that provider: deleted when
    /// switching away, and replaced with MultiClaude's own pointer when switching to a provider
    /// for which a catalog was generated; one brought in by the proxy contract is likewise deleted
    /// when exiting the proxy. A pointer the user wrote directly into live is always kept.
    #[tokio::test]
    #[serial]
    async fn codex_a_row_catalog_pointer_leaves_with_its_provider() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(CODEX_USER_LIVE, None);
        let a = codex_row(
            "a",
            "https://a.example/v1",
            "model_catalog_json = \"/work/a-catalog.json\"",
        );
        let mut b = codex_row("b", "https://b.example/v1", "");
        b.settings_config["modelCatalog"] = json!({ "models": [{ "model": "gpt-b" }] });
        let c = codex_row("c", "https://c.example/v1", "");
        let state = state_with(AppType::Codex, &[a, b, c], "c").await;
        let pointer = || {
            codex_doc()
                .get("model_catalog_json")
                .and_then(|value| value.as_str().map(str::to_string))
        };
        let ours = crate::live::project::codex::CATALOG_FILENAME;

        ProviderService::switch(&state, AppType::Codex, "a").expect("to a");
        assert_eq!(pointer().as_deref(), Some("/work/a-catalog.json"));
        ProviderService::switch(&state, AppType::Codex, "b").expect("to b");
        assert_eq!(pointer().as_deref(), Some(ours), "{}", codex_text());
        ProviderService::switch(&state, AppType::Codex, "a").expect("back to a");
        ProviderService::switch(&state, AppType::Codex, "c").expect("to c");
        assert_eq!(pointer(), None, "{}", codex_text());

        // Proxy mode: the route changes from c to a, and the contract brings in a's pointer; it
        // is deleted when exiting the proxy writes back direct c.
        enter(&state, &AppType::Codex, false).await.expect("enter");
        ProviderService::switch(&state, AppType::Codex, "a").expect("route to a");
        assert_eq!(pointer().as_deref(), Some("/work/a-catalog.json"));
        exit(&state, &AppType::Codex).await.expect("exit");
        assert_eq!(pointer(), None, "{}", codex_text());

        // The pointer is a key field: a value hand-written into live is not kept; it is replaced
        // with MultiClaude's when there is a catalog, and deleted when there is none.
        let with_user = format!("model_catalog_json = \"/work/mine.json\"\n{}", codex_text());
        fs::write(codex_config_path(), with_user).unwrap();
        ProviderService::switch(&state, AppType::Codex, "b").expect("to b");
        assert_eq!(pointer().as_deref(), Some(ours), "{}", codex_text());
        let with_user = codex_text().replace(
            &format!("model_catalog_json = \"{ours}\""),
            "model_catalog_json = \"/work/mine.json\"",
        );
        fs::write(codex_config_path(), with_user).unwrap();
        ProviderService::switch(&state, AppType::Codex, "c").expect("to c");
        assert_eq!(pointer(), None, "{}", codex_text());
    }

    #[tokio::test]
    #[serial]
    async fn codex_exclusive_fields_the_user_changed_stay() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(CODEX_USER_LIVE, None);
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;
        let edited = CODEX_USER_LIVE.replace(
            "model_context_window = 200000",
            "model_context_window = 150000",
        );
        seed_codex(&edited, None);

        ProviderService::switch(&state, AppType::Codex, "b").expect("switch to b");
        assert_eq!(
            codex_doc()["model_context_window"].as_integer(),
            Some(150000),
            "a value the user changed is not A's to remove"
        );
    }

    #[tokio::test]
    #[serial]
    async fn codex_official_switch_leaves_a_dormant_route_table() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(CODEX_USER_LIVE, Some(&chatgpt_login("acct")));
        let [a, b] = codex_a_b();
        let state = state_with(AppType::Codex, &[a, b, codex_official()], "a").await;

        ProviderService::switch(
            &state,
            AppType::Codex,
            crate::database::CODEX_OFFICIAL_PROVIDER_ID,
        )
        .expect("switch to official");
        let text = codex_text();
        let doc = codex_doc();
        assert!(doc.get("model_provider").is_none(), "{text}");
        let dormant = &doc["model_providers"]["custom"];
        assert_eq!(
            dormant["base_url"].as_str(),
            Some("http://127.0.0.1:15721/v1"),
            "the dormant table points at the configured local proxy: {text}"
        );
        assert_eq!(
            dormant["experimental_bearer_token"].as_str(),
            Some(PROXY_TOKEN_PLACEHOLDER)
        );
        assert!(dormant.get("name").is_some(), "Codex loads it: {text}");
        assert!(!text.contains("sk-a"), "no real key stays behind: {text}");
        assert_eq!(codex_user_parts(&text).len(), 6, "{text}");
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(codex_auth_path()).unwrap()).unwrap(),
            chatgpt_login("acct"),
            "the official login is untouched"
        );
    }

    #[tokio::test]
    #[serial]
    async fn codex_an_active_profile_overriding_the_route_is_refused_without_side_effects() {
        let _home = Home::new();
        set_preservation(true);
        let live = format!(
            "profile = \"work\"\n{CODEX_USER_LIVE}\n[profiles.work]\nmodel_provider = \"ollama_local\"\n"
        );
        seed_codex(&live, None);
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;
        let mtime = fs::metadata(codex_config_path())
            .unwrap()
            .modified()
            .unwrap();

        let err = ProviderService::switch(&state, AppType::Codex, "b").expect_err("refused");
        assert!(err.to_string().contains("work"), "{err}");
        assert_eq!(codex_text(), live);
        assert_eq!(
            fs::metadata(codex_config_path())
                .unwrap()
                .modified()
                .unwrap(),
            mtime
        );
        assert_eq!(direct(&state, &AppType::Codex).as_deref(), Some("a"));
    }

    /// The active profile explicitly selects the built-in `openai`: it goes to the same place as
    /// an official card that doesn't write model_provider, so switching to the official card isn't
    /// rejected; switching to a third party still is.
    #[tokio::test]
    #[serial]
    async fn codex_a_profile_selecting_the_built_in_openai_allows_the_official_card() {
        let _home = Home::new();
        set_preservation(true);
        let live = format!(
            "profile = \"work\"\n{CODEX_USER_LIVE}\n[profiles.work]\nmodel_provider = \"openai\"\n"
        );
        seed_codex(&live, Some(&chatgpt_login("acct")));
        let [a, b] = codex_a_b();
        let state = state_with(AppType::Codex, &[a, b, codex_official()], "a").await;

        ProviderService::switch(
            &state,
            AppType::Codex,
            crate::database::CODEX_OFFICIAL_PROVIDER_ID,
        )
        .expect("switch to official");
        let doc = codex_doc();
        assert!(doc.get("model_provider").is_none());
        assert_eq!(
            doc["profiles"]["work"]["model_provider"].as_str(),
            Some("openai")
        );

        let err = ProviderService::switch(&state, AppType::Codex, "b").expect_err("refused");
        assert!(err.to_string().contains("work"), "{err}");
    }

    #[tokio::test]
    #[serial]
    async fn codex_migration_retires_only_tables_cc_switch_wrote() {
        let _home = Home::new();
        set_preservation(true);
        // Tables written wholesale under the row's id by old versions: a (id and address both
        // match a's row), b whose address the user changed, c referenced by a profile, proxy
        // placeholder leftovers, and the user's own ollama_local.
        let live = r#"model_provider = "a"
model = "gpt-a"

[model_providers.a]
name = "a"
base_url = "https://a.example/v1"
experimental_bearer_token = "sk-a"

[model_providers.b]
name = "b"
base_url = "https://my-own-b.example/v1"

[model_providers.c]
name = "c"
base_url = "https://c.example/v1"

[model_providers.deepseek]
name = "deepseek"
base_url = "http://127.0.0.1:15721/v1"
experimental_bearer_token = "PROXY_MANAGED"

[model_providers.ollama_local]
name = "Ollama"
base_url = "http://localhost:11434/v1"

[profiles.side]
model_provider = "c"
"#;
        seed_codex(live, None);
        let [a, b] = codex_a_b();
        let c = codex_row("c", "https://c.example/v1", "");
        let state = state_with(AppType::Codex, &[a, b, c], "a").await;

        ProviderService::switch(&state, AppType::Codex, "b").expect("switch to b");
        let text = codex_text();
        let providers = codex_doc()["model_providers"].as_table().unwrap().clone();
        assert!(!providers.contains_key("a"), "provably ours: {text}");
        assert!(
            !providers.contains_key("deepseek"),
            "placeholder leftover: {text}"
        );
        assert!(
            providers.contains_key("b"),
            "address differs, not provably ours"
        );
        assert!(providers.contains_key("c"), "a profile still selects it");
        assert!(
            providers.contains_key("ollama_local"),
            "the user's own table"
        );
        assert!(!text.contains("sk-a"), "{text}");
    }

    #[tokio::test]
    #[serial]
    async fn codex_switch_crash_rolls_every_file_forward() {
        let _home = Home::new();
        set_preservation(false);
        seed_codex(CODEX_USER_LIVE, Some(&chatgpt_login("acct")));
        let [a, mut b] = codex_a_b();
        b.settings_config["modelCatalog"] = json!({ "models": [{ "model": "gpt-b" }] });
        let state = state_with(AppType::Codex, &[a, b, codex_official()], "a").await;
        ProviderService::switch(
            &state,
            AppType::Codex,
            crate::database::CODEX_OFFICIAL_PROVIDER_ID,
        )
        .expect("official");

        // Official → b: delete auth.json (stash the login), change config.toml and write the
        // model catalog, committed together.
        for point in ["published:0", "published:1", "published:2", "target"] {
            ProviderService::switch(
                &state,
                AppType::Codex,
                crate::database::CODEX_OFFICIAL_PROVIDER_ID,
            )
            .expect("reset to official");
            assert!(codex_auth_path().exists(), "{point}: login restored");
            failpoint::crash_at(Some(point));
            let crashed = ProviderService::switch(&state, AppType::Codex, "b");
            failpoint::crash_at(None);
            assert!(crashed.is_err(), "{point}");

            crate::mode::operation::recover_on_startup(&state.db);
            assert!(!codex_auth_path().exists(), "{point}: auth.json deleted");
            assert_eq!(codex_doc()["model"].as_str(), Some("gpt-b"), "{point}");
            assert!(
                crate::codex_config::get_codex_model_catalog_path().exists(),
                "{point}: catalog written"
            );
            assert_eq!(
                direct(&state, &AppType::Codex).as_deref(),
                Some("b"),
                "{point}"
            );
        }
    }

    #[tokio::test]
    #[serial]
    async fn codex_preservation_off_gives_the_login_back_on_the_way_to_official() {
        let _home = Home::new();
        set_preservation(false);
        seed_codex("", Some(&chatgpt_login("acct")));
        let [a, b] = codex_a_b();
        let official = codex_official();
        let state = state_with(AppType::Codex, &[a, b, official.clone()], &official.id).await;
        let login = || -> Option<Value> {
            fs::read(codex_auth_path())
                .ok()
                .map(|bytes| serde_json::from_slice(&bytes).unwrap())
        };

        ProviderService::switch(&state, AppType::Codex, "a").expect("to a");
        assert_eq!(login(), None, "no login next to a third-party route");
        ProviderService::switch(&state, AppType::Codex, "b").expect("to b");
        ProviderService::switch(&state, AppType::Codex, &official.id).expect("to official");
        assert_eq!(
            login(),
            Some(chatgpt_login("acct")),
            "the same login comes back"
        );
        let row = state
            .db
            .get_provider_by_id(&official.id, "codex")
            .unwrap()
            .unwrap();
        assert_eq!(
            row.settings_config["auth"],
            json!({}),
            "the login never goes into the row (it would sync to the cloud)"
        );

        // Log out on the official card, switch away and back: stays logged out.
        fs::remove_file(codex_auth_path()).unwrap();
        ProviderService::switch(&state, AppType::Codex, "a").expect("to a");
        ProviderService::switch(&state, AppType::Codex, &official.id).expect("to official");
        assert_eq!(login(), None, "logging out sticks");
    }

    fn codex_login_on_disk() -> Value {
        crate::config::read_json_file(&codex_auth_path()).unwrap()
    }

    /// Official → a: fails after auth.json was deleted. The login exists only in the stashed temp
    /// file, and the pointer didn't move.
    async fn codex_switch_interrupted_after_auth_json() -> (AppState, Provider) {
        set_preservation(false);
        seed_codex(CODEX_USER_LIVE, Some(&chatgpt_login("acct")));
        let [a, b] = codex_a_b();
        let official = codex_official();
        let state = state_with(AppType::Codex, &[a, b, official.clone()], &official.id).await;
        ProviderService::switch(&state, AppType::Codex, &official.id).expect("official");
        failpoint::crash_at(Some("published:0"));
        let failed = ProviderService::switch(&state, AppType::Codex, "a");
        failpoint::crash_at(None);
        assert!(failed.is_err());
        assert!(!codex_auth_path().exists());
        assert_eq!(
            direct(&state, &AppType::Codex).as_deref(),
            Some(official.id.as_str())
        );
        (state, official)
    }

    #[tokio::test]
    #[serial]
    async fn codex_a_retry_after_a_failed_switch_finishes_it_first() {
        let _home = Home::new();
        let (state, official) = codex_switch_interrupted_after_auth_json().await;

        // Retry switching to b: first complete to a, then switch from a to b based on the
        // completed auth.json and stash.
        ProviderService::switch(&state, AppType::Codex, "b").expect("retry");
        assert_eq!(direct(&state, &AppType::Codex).as_deref(), Some("b"));
        assert_eq!(codex_doc()["model"].as_str(), Some("gpt-b"));
        ProviderService::switch(&state, AppType::Codex, &official.id).expect("to official");
        assert_eq!(codex_login_on_disk(), chatgpt_login("acct"));
    }

    #[tokio::test]
    #[serial]
    async fn codex_an_interrupted_switch_keeps_the_login_when_codex_changed_config_toml() {
        let _home = Home::new();
        let (state, official) = codex_switch_interrupted_after_auth_json().await;
        // Before completion, Codex itself changed config.toml (trusted a new project).
        let mut text = codex_text();
        text.push_str("\n[projects.\"/new\"]\ntrust_level = \"trusted\"\n");
        fs::write(codex_config_path(), &text).unwrap();

        crate::mode::operation::recover_on_startup(&state.db);
        assert_eq!(
            direct(&state, &AppType::Codex).as_deref(),
            Some("a"),
            "the pointer follows the auth.json already deleted"
        );
        assert_eq!(codex_text(), text, "Codex's own change is left alone");
        ProviderService::switch(&state, AppType::Codex, &official.id).expect("to official");
        assert_eq!(
            codex_login_on_disk(),
            chatgpt_login("acct"),
            "the login made it into the stash"
        );
    }

    /// A published file was changed by the client again before completion (here the user logged in
    /// again in Codex and wrote a new auth.json): the files alone can't tell whether publishing
    /// had started, so go by "publishing started" in pending and roll forward anyway; the
    /// not-yet-written login stash must not be lost, and the auth.json written by the client is
    /// left alone.
    #[tokio::test]
    #[serial]
    async fn codex_an_interrupted_switch_keeps_the_stash_when_the_published_file_changed_again() {
        let _home = Home::new();
        let (state, _official) = codex_switch_interrupted_after_auth_json().await;
        fs::write(codex_auth_path(), chatgpt_login("other").to_string()).unwrap();

        crate::mode::operation::recover_on_startup(&state.db);
        assert_eq!(direct(&state, &AppType::Codex).as_deref(), Some("a"));
        assert_eq!(codex_doc()["model"].as_str(), Some("gpt-a"));
        let stash = fs::read_to_string(DeviceStore::for_device().file("codex-login-stash.json"))
            .expect("the stash was published");
        assert!(stash.contains("refresh-acct"), "{stash}");
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(codex_auth_path()).unwrap()).unwrap(),
            chatgpt_login("other")
        );
    }

    #[tokio::test]
    #[serial]
    async fn codex_an_unreadable_login_stash_is_never_overwritten() {
        let _home = Home::new();
        set_preservation(false);
        seed_codex(CODEX_USER_LIVE, Some(&chatgpt_login("acct")));
        let stash = DeviceStore::for_device().file("codex-login-stash.json");
        fs::create_dir_all(stash.parent().unwrap()).unwrap();
        let broken = br#"{"logins":{"account:old":{"tokens":{"refresh_token":"salvageable"}}},"#;
        fs::write(&stash, broken).unwrap();
        let [a, b] = codex_a_b();
        let official = codex_official();
        let state = state_with(AppType::Codex, &[a, b, official.clone()], &official.id).await;

        // Switching to a third party requires stashing the login in auth.json: stop and write
        // nothing.
        let err = ProviderService::switch(&state, AppType::Codex, "a").expect_err("refused");
        assert!(err.to_string().contains("codex-login-stash.json"), "{err}");
        assert_eq!(fs::read(&stash).unwrap(), broken);
        assert_eq!(codex_login_on_disk(), chatgpt_login("acct"));
        assert_eq!(codex_text(), CODEX_USER_LIVE);

        // Switches that don't need the stash proceed as usual.
        fs::remove_file(codex_auth_path()).unwrap();
        ProviderService::switch(&state, AppType::Codex, "b").expect("nothing to stash");
        assert_eq!(fs::read(&stash).unwrap(), broken);
    }

    #[tokio::test]
    #[serial]
    async fn codex_official_routes_for_different_accounts_swap_the_login() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex("", Some(&chatgpt_login("acct-a")));
        // Two official cards not bound to a managed account, each with an account stored in its
        // row (backfilled by an old version, collected when the stash is first created).
        let official = |id: &str| {
            let mut row = Provider::with_id(
                id.to_string(),
                id.to_uppercase(),
                json!({ "auth": chatgpt_login(id), "config": "" }),
                None,
            );
            row.category = Some("official".to_string());
            row
        };
        let state = state_with(
            AppType::Codex,
            &[official("acct-a"), official("acct-b")],
            "acct-a",
        )
        .await;
        let account = || codex_login_on_disk()["tokens"]["account_id"].clone();
        ProviderService::switch(&state, AppType::Codex, "acct-a").expect("direct a");
        assert_eq!(account(), json!("acct-a"));
        ProviderService::switch(&state, AppType::Codex, "acct-b").expect("direct b");
        assert_eq!(
            account(),
            json!("acct-b"),
            "the direct switch swaps accounts"
        );
        ProviderService::switch(&state, AppType::Codex, "acct-a").expect("direct a again");

        enter(&state, &AppType::Codex, false).await.expect("enter");
        switch_route(&state, &AppType::Codex, "acct-b")
            .await
            .expect("route to b");
        assert_eq!(
            account(),
            json!("acct-b"),
            "Codex signs in as the route's account"
        );
        switch_route(&state, &AppType::Codex, "acct-a")
            .await
            .expect("route back to a");
        assert_eq!(account(), json!("acct-a"));
        exit(&state, &AppType::Codex).await.expect("exit");
    }

    #[tokio::test]
    #[serial]
    async fn claude_a_retry_after_a_failed_switch_removes_the_failed_targets_exclusive_fields() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let a = claude("a", "https://a.example", json!({}));
        let b = claude(
            "b",
            "https://b.example",
            json!({ "CLAUDE_CODE_DISABLE_ARTIFACT": "1" }),
        );
        let c = claude("c", "https://c.example", json!({}));
        let state = state_with(AppType::Claude, &[a, b, c], "a").await;

        // Switching to b: settings.json has been written, failure before the pointer is settled.
        failpoint::crash_at(Some("published:0"));
        let failed = ProviderService::switch(&state, AppType::Claude, "b");
        failpoint::crash_at(None);
        assert!(failed.is_err());
        assert_eq!(settings()["env"]["CLAUDE_CODE_DISABLE_ARTIFACT"], "1");
        assert_eq!(direct(&state, &AppType::Claude).as_deref(), Some("a"));

        // Retry switching to c: first complete to b, then delete the exclusive fields b brought
        // in according to b.
        ProviderService::switch(&state, AppType::Claude, "c").expect("retry");
        assert_eq!(direct(&state, &AppType::Claude).as_deref(), Some("c"));
        let env = &settings()["env"];
        assert_eq!(env["ANTHROPIC_BASE_URL"], "https://c.example");
        assert!(env.get("CLAUDE_CODE_DISABLE_ARTIFACT").is_none(), "{env}");
    }

    #[tokio::test]
    #[serial]
    async fn codex_keyring_logins_keep_requires_openai_auth_on_the_preservation_setting() {
        let _home = Home::new();
        for preserve in [true, false] {
            set_preservation(preserve);
            seed_codex("cli_auth_credentials_store = \"keyring\"\n", None);
            let state = state_with(AppType::Codex, &codex_a_b(), "a").await;
            ProviderService::switch(&state, AppType::Codex, "b").expect("to b");
            let doc = codex_doc();
            assert_eq!(
                doc["model_providers"]["custom"]["requires_openai_auth"].as_bool(),
                Some(preserve),
                "the login lives in the keyring, auth.json says nothing (preserve={preserve})"
            );
            assert_eq!(doc["cli_auth_credentials_store"].as_str(), Some("keyring"));
        }
    }

    #[tokio::test]
    #[serial]
    async fn codex_route_switch_with_the_same_contract_leaves_the_client_files_alone() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(CODEX_USER_LIVE, None);
        // b and c look the same to the client (same model name, no exclusive fields); only the
        // upstream and key differ.
        let [a, b] = codex_a_b();
        let mut c = codex_row("c", "https://c.example/v1", "");
        c.settings_config["config"] = json!(c.settings_config["config"]
            .as_str()
            .unwrap()
            .replace("gpt-c", "gpt-b"));
        // d and b differ only in model name.
        let d = codex_row("d", "https://d.example/v1", "");
        let state = state_with(AppType::Codex, &[a, b, c, d], "b").await;
        enter(&state, &AppType::Codex, false).await.expect("enter");
        let entered = codex_text();
        assert!(entered.contains(PROXY_TOKEN_PLACEHOLDER), "{entered}");
        assert!(!entered.contains("sk-b"), "{entered}");
        let mtime = fs::metadata(codex_config_path())
            .unwrap()
            .modified()
            .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(codex_config_path(), fs::Permissions::from_mode(0o000)).unwrap();
        }
        ProviderService::switch(&state, AppType::Codex, "c").expect("switch route");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(codex_config_path(), fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(codex_text(), entered);
        assert_eq!(
            fs::metadata(codex_config_path())
                .unwrap()
                .modified()
                .unwrap(),
            mtime
        );
        assert_eq!(in_use(&state, &AppType::Codex).as_deref(), Some("c"));

        // Changing to d, which differs only in model name: the contract changed, so the client is
        // rewritten first.
        ProviderService::switch(&state, AppType::Codex, "d").expect("route to d");
        assert_eq!(codex_doc()["model"].as_str(), Some("gpt-d"));
        // Changing to a, whose exclusive fields also differ: rewritten likewise.
        ProviderService::switch(&state, AppType::Codex, "a").expect("route to a");
        assert_eq!(codex_doc()["model"].as_str(), Some("gpt-a"));
        assert_eq!(direct(&state, &AppType::Codex).as_deref(), Some("b"));

        exit(&state, &AppType::Codex).await.expect("exit");
        let back = codex_text();
        assert_eq!(codex_doc()["model"].as_str(), Some("gpt-b"));
        assert!(
            back.contains("sk-b") && !back.contains(PROXY_TOKEN_PLACEHOLDER),
            "{back}"
        );
        assert_eq!(codex_user_parts(&back).len(), 6, "{back}");
    }

    #[tokio::test]
    #[serial]
    async fn codex_editor_saves_key_fields_to_the_row_and_global_edits_to_live() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(CODEX_USER_LIVE, None);
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;
        let save = |id: &str, settings: Value, base: Value| {
            let mut row = state.db.get_provider_by_id(id, "codex").unwrap().unwrap();
            row.settings_config = settings;
            ProviderService::update_from_editor(
                &state,
                AppType::Codex,
                Some(id),
                row,
                Some(crate::services::provider::EditorSave {
                    base,
                    draft: None,
                    on_conflict: Default::default(),
                }),
            )
        };

        // Editing the non-current b: what is shown is config.toml after switching to b (the key
        // is in the input field, not in the TOML).
        let b_row = state.db.get_provider_by_id("b", "codex").unwrap().unwrap();
        let view =
            ProviderService::editor_view(&state, AppType::Codex, &b_row.settings_config, None)
                .expect("view b");
        let shown = view.settings["config"].as_str().unwrap().to_string();
        assert!(
            shown.contains("gpt-b") && shown.contains("https://b.example/v1"),
            "{shown}"
        );
        assert!(!shown.contains("sk-b"), "{shown}");
        assert_eq!(codex_user_parts(&shown).len(), 6, "{shown}");

        let mut edited = view.settings.clone();
        edited["config"] = json!(
            shown
                .replace("\"on-request\"", "\"never\"")
                .replace("\"gpt-b\"", "\"gpt-b2\"")
                + "\n[mcp_servers.git]\ncommand = \"git\"\n"
        );
        save("b", edited, view.settings.clone()).expect("save b");
        let live = codex_text();
        assert!(
            live.contains("approval_policy = \"never\""),
            "global edit applied: {live}"
        );
        assert!(live.contains("[mcp_servers.git]"), "{live}");
        assert_eq!(
            codex_doc()["model"].as_str(),
            Some("gpt-a"),
            "b is not current: {live}"
        );
        let b_row = state.db.get_provider_by_id("b", "codex").unwrap().unwrap();
        let b_config = b_row.settings_config["config"].as_str().unwrap();
        assert!(
            b_config.contains("gpt-b2") && !b_config.contains("approval_policy"),
            "{b_config}"
        );

        // Editing the current a: the key fields go into live immediately.
        let a_row = state.db.get_provider_by_id("a", "codex").unwrap().unwrap();
        let view =
            ProviderService::editor_view(&state, AppType::Codex, &a_row.settings_config, None)
                .expect("view a");
        let mut edited = view.settings.clone();
        edited["config"] = json!(view.settings["config"]
            .as_str()
            .unwrap()
            .replace("\"gpt-a\"", "\"gpt-a2\""));
        save("a", edited, view.settings.clone()).expect("save a");
        assert_eq!(codex_doc()["model"].as_str(), Some("gpt-a2"));
        assert!(codex_text().contains("[mcp_servers.git]"));

        // Another program changed the same key after the editor was opened: saving reports a
        // conflict and writes nothing.
        let a_row = state.db.get_provider_by_id("a", "codex").unwrap().unwrap();
        let view =
            ProviderService::editor_view(&state, AppType::Codex, &a_row.settings_config, None)
                .expect("view a again");
        let outside = codex_text().replace("\"never\"", "\"untrusted\"");
        fs::write(codex_config_path(), &outside).unwrap();
        let mut edited = view.settings.clone();
        edited["config"] = json!(view.settings["config"]
            .as_str()
            .unwrap()
            .replace("\"never\"", "\"on-failure\""));
        let err = save("a", edited, view.settings.clone()).expect_err("conflict");
        assert!(
            err.to_string()
                .contains(crate::live::patch::EDIT_CONFLICT_CODE),
            "{err}"
        );
        assert_eq!(codex_text(), outside);
    }

    /// Exclusive fields the user wrote into live themselves (things like `model_verbosity`) don't
    /// belong to the current provider: saving unchanged doesn't pull them into the row, so
    /// switching away doesn't delete them either; deleting one in the editor deletes it from live;
    /// newly added exclusive fields belong to the provider.
    #[tokio::test]
    #[serial]
    async fn codex_editor_leaves_exclusive_fields_from_live_to_the_user() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(
            &CODEX_USER_LIVE.replace(
                "model = \"gpt-a\"\n",
                "model = \"gpt-a\"\nmodel_verbosity = \"high\"\nmodel_supports_reasoning_summaries = true\n",
            ),
            None,
        );
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;
        let open = |id: &str| {
            let row = state.db.get_provider_by_id(id, "codex").unwrap().unwrap();
            let view =
                ProviderService::editor_view(&state, AppType::Codex, &row.settings_config, None)
                    .expect("view");
            (row, view.settings)
        };
        let save = |mut row: Provider, edited: Value, base: Value| {
            row.settings_config = edited;
            ProviderService::update_from_editor(
                &state,
                AppType::Codex,
                None,
                row,
                Some(crate::services::provider::EditorSave {
                    base,
                    draft: None,
                    on_conflict: Default::default(),
                }),
            )
        };
        let a_config = |state: &AppState| {
            state
                .db
                .get_provider_by_id("a", "codex")
                .unwrap()
                .unwrap()
                .settings_config["config"]
                .as_str()
                .unwrap()
                .to_string()
        };

        // Only rename; the config is saved unchanged.
        let (mut row, base) = open("a");
        row.name = "renamed".into();
        save(row, base.clone(), base).expect("save as is");
        let config = a_config(&state);
        assert!(
            config.contains("model_context_window = 200000")
                && !config.contains("model_verbosity")
                && !config.contains("model_supports_reasoning_summaries"),
            "{config}"
        );

        // Delete one brought in from live, and add one of the provider's own.
        let (row, base) = open("a");
        let mut edited = base.clone();
        edited["config"] = json!(base["config"]
            .as_str()
            .unwrap()
            .replace("model_supports_reasoning_summaries = true\n", "")
            .replace(
                "model_verbosity",
                "model_auto_compact_token_limit = 100000\nmodel_verbosity"
            ));
        save(row, edited, base).expect("save edits");
        let live = codex_text();
        assert!(
            !live.contains("model_supports_reasoning_summaries")
                && live.contains("model_auto_compact_token_limit = 100000"),
            "{live}"
        );
        let config = a_config(&state);
        assert!(
            config.contains("model_auto_compact_token_limit = 100000")
                && !config.contains("model_verbosity"),
            "{config}"
        );

        ProviderService::switch(&state, AppType::Codex, "b").expect("switch to b");
        let live = codex_doc();
        assert_eq!(live["model_verbosity"].as_str(), Some("high"));
        assert!(live.get("model_auto_compact_token_limit").is_none());
        assert!(live.get("model_context_window").is_none());
    }

    /// After the editor was opened, the client changed an exclusive field brought in from live:
    /// the user didn't touch it, so saving neither pulls it into the row nor writes back the value
    /// from when it was opened. When the active profile in live selects a route table, both
    /// editing and adding still save.
    #[tokio::test]
    #[serial]
    async fn codex_editor_leaves_what_the_user_did_not_touch_to_the_client() {
        let _home = Home::new();
        set_preservation(true);
        let live = CODEX_USER_LIVE.replace(
            "model = \"gpt-a\"\n",
            "model = \"gpt-a\"\nmodel_verbosity = \"high\"\n",
        );
        seed_codex(
            &format!("profile = \"work\"\n{live}\n[profiles.work]\nmodel_provider = \"custom\"\n"),
            None,
        );
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;

        let mut row = state.db.get_provider_by_id("a", "codex").unwrap().unwrap();
        let base = ProviderService::editor_view(&state, AppType::Codex, &row.settings_config, None)
            .expect("view")
            .settings;
        let changed =
            codex_text().replace("model_verbosity = \"high\"", "model_verbosity = \"low\"");
        fs::write(codex_config_path(), &changed).unwrap();
        row.name = "renamed".into();
        row.settings_config = base.clone();
        ProviderService::update_from_editor(
            &state,
            AppType::Codex,
            None,
            row,
            Some(crate::services::provider::EditorSave {
                base,
                draft: None,
                on_conflict: Default::default(),
            }),
        )
        .expect("save with the profile active");
        let doc = codex_doc();
        assert_eq!(
            doc["model_verbosity"].as_str(),
            Some("low"),
            "{}",
            codex_text()
        );
        assert_eq!(
            doc["profiles"]["work"]["model_provider"].as_str(),
            Some("custom")
        );
        let stored = state.db.get_provider_by_id("a", "codex").unwrap().unwrap();
        assert!(!stored.settings_config["config"]
            .as_str()
            .unwrap()
            .contains("model_verbosity"));

        let draft = codex_row("c", "https://c.example/v1", "");
        let view =
            ProviderService::editor_view(&state, AppType::Codex, &draft.settings_config, None)
                .expect("draft view");
        add_from_editor(
            &state,
            AppType::Codex,
            draft,
            view.settings.clone(),
            view.settings,
        )
        .expect("add with the profile active");
    }

    /// After the add dialog was opened, the client changed an exclusive field brought in from
    /// live: the draft doesn't have it, so saving doesn't pull it into the new provider, and after
    /// switching to the new provider and away again the client's changed value is still there.
    /// Exclusive fields that come with the preset still belong to the new provider.
    #[tokio::test]
    #[serial]
    async fn codex_add_dialog_leaves_a_live_field_changed_after_opening_to_the_client() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(
            &CODEX_USER_LIVE.replace(
                "model = \"gpt-a\"\n",
                "model = \"gpt-a\"\nmodel_verbosity = \"high\"\n",
            ),
            None,
        );
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;
        let config_of = |id: &str| {
            state
                .db
                .get_provider_by_id(id, "codex")
                .unwrap()
                .unwrap()
                .settings_config["config"]
                .as_str()
                .unwrap()
                .to_string()
        };

        let draft = codex_row(
            "c",
            "https://c.example/v1",
            "model_auto_compact_token_limit = 90000",
        );
        let view =
            ProviderService::editor_view(&state, AppType::Codex, &draft.settings_config, None)
                .expect("draft view");
        let changed =
            codex_text().replace("model_verbosity = \"high\"", "model_verbosity = \"low\"");
        fs::write(codex_config_path(), changed).unwrap();
        add_from_editor(
            &state,
            AppType::Codex,
            draft,
            view.settings.clone(),
            view.settings,
        )
        .expect("add c");
        let stored = config_of("c");
        assert!(
            stored.contains("model_auto_compact_token_limit = 90000")
                && !stored.contains("model_verbosity"),
            "{stored}"
        );
        ProviderService::switch(&state, AppType::Codex, "c").expect("to c");
        ProviderService::switch(&state, AppType::Codex, "b").expect("to b");
        assert_eq!(codex_doc()["model_verbosity"].as_str(), Some("low"));

        // Old callers don't pass the draft: fall back to comparing with the user's own values in
        // live (which tells them apart when live wasn't modified).
        let mut legacy = codex_row(
            "d",
            "https://d.example/v1",
            "model_auto_compact_token_limit = 80000",
        );
        let base =
            ProviderService::editor_view(&state, AppType::Codex, &legacy.settings_config, None)
                .expect("legacy view")
                .settings;
        legacy.settings_config = base.clone();
        ProviderService::add_from_editor(
            &state,
            AppType::Codex,
            legacy,
            true,
            Some(crate::services::provider::EditorSave {
                base,
                draft: None,
                on_conflict: Default::default(),
            }),
        )
        .expect("add d");
        let stored = config_of("d");
        assert!(
            stored.contains("model_auto_compact_token_limit = 80000")
                && !stored.contains("model_verbosity"),
            "{stored}"
        );
    }

    /// In the editor the route table was renamed from custom to another table: that table belongs
    /// to the provider (collected into the custom table by content) and isn't written into live as
    /// a global setting; after switching away neither the table nor the key in it remains.
    #[tokio::test]
    #[serial]
    async fn codex_editor_route_table_renamed_in_the_editor_stays_with_the_provider() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(CODEX_USER_LIVE, None);
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;

        let mut row = state.db.get_provider_by_id("a", "codex").unwrap().unwrap();
        let view = ProviderService::editor_view(&state, AppType::Codex, &row.settings_config, None)
            .expect("view a");
        let shown = view.settings["config"].as_str().unwrap();
        assert!(shown.contains("[model_providers.custom]\n"), "{shown}");
        let mut edited = view.settings.clone();
        edited["config"] = json!(shown
            .replace(
                "model_provider = \"custom\"",
                "model_provider = \"deepseek\""
            )
            .replace(
                "[model_providers.custom]\n",
                "[model_providers.deepseek]\nexperimental_bearer_token = \"sk-secret\"\n",
            ));
        row.settings_config = edited;
        ProviderService::update_from_editor(
            &state,
            AppType::Codex,
            None,
            row,
            Some(crate::services::provider::EditorSave {
                base: view.settings,
                draft: None,
                on_conflict: Default::default(),
            }),
        )
        .expect("save");
        let live = codex_text();
        assert!(!live.contains("[model_providers.deepseek]"), "{live}");
        assert!(live.contains("[model_providers.ollama_local]"), "{live}");

        ProviderService::switch(&state, AppType::Codex, "b").expect("switch to b");
        let live = codex_text();
        assert!(
            !live.contains("sk-secret") && !live.contains("deepseek"),
            "{live}"
        );
    }

    #[tokio::test]
    #[serial]
    async fn codex_a_login_refreshed_during_the_switch_is_never_overwritten() {
        let _home = Home::new();
        set_preservation(false);
        seed_codex("", Some(&chatgpt_login("acct")));
        let [a, _] = codex_a_b();
        let official = codex_official();
        let state = state_with(AppType::Codex, &[a, official.clone()], &official.id).await;
        let config_before = codex_text();

        // After planning to delete auth.json and before publishing, Codex CLI refreshed the
        // login.
        let mut refreshed = chatgpt_login("acct");
        refreshed["tokens"]["refresh_token"] = json!("refresh-acct-2");
        let fresh = refreshed.to_string();
        failpoint::on_before_publish(Some(Box::new(move |_, path: &std::path::Path| {
            if path == codex_auth_path() {
                fs::write(path, &fresh).unwrap();
            }
        })));
        let result = ProviderService::switch(&state, AppType::Codex, "a");
        failpoint::on_before_publish(None);

        assert!(
            result.is_err(),
            "the switch stops instead of deleting a newer login"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(codex_auth_path()).unwrap()).unwrap(),
            refreshed
        );
        assert_eq!(codex_text(), config_before, "nothing else was published");
        assert_eq!(
            direct(&state, &AppType::Codex).as_deref(),
            Some(official.id.as_str())
        );
        assert!(
            state::pending(&DeviceStore::for_device(), "codex")
                .unwrap()
                .is_none(),
            "an operation that never published leaves no pending"
        );
    }

    // ===== Gemini CLI =====

    const GEMINI_USER_ENV: &str = "# my notes\nGEMINI_SANDBOX=docker\nGEMINI_API_KEY=key-a\nDEBUG=1\nGOOGLE_GEMINI_BASE_URL=https://a.example\nGEMINI_MODEL=m-a\n";
    const GEMINI_USER_SETTINGS: &str = r#"{
  "model": {
    "name": "m-a",
    "compressionThreshold": 0.5
  },
  "security": {
    "auth": {
      "selectedType": "gemini-api-key"
    }
  },
  "mcpServers": {
    "fs": {
      "command": "fs"
    }
  }
}
"#;

    fn gemini_env_path() -> std::path::PathBuf {
        crate::gemini_config::get_gemini_env_path()
    }

    fn gemini_settings_path() -> std::path::PathBuf {
        crate::gemini_config::get_gemini_settings_path()
    }

    fn seed_gemini(env: &str, settings: &str) {
        fs::create_dir_all(gemini_env_path().parent().unwrap()).unwrap();
        fs::write(gemini_env_path(), env).unwrap();
        fs::write(gemini_settings_path(), settings).unwrap();
    }

    fn gemini_env() -> String {
        fs::read_to_string(gemini_env_path()).unwrap()
    }

    fn gemini_settings() -> Value {
        serde_json::from_slice(&fs::read(gemini_settings_path()).unwrap()).unwrap()
    }

    /// The user's own lines in `.env` (comments, non-key fields), in their original order.
    fn gemini_user_lines(text: &str) -> Vec<String> {
        text.lines()
            .filter(|line| {
                line.split_once('=')
                    .is_none_or(|(key, _)| !crate::live::floor::gemini_floor_env(key.trim()))
            })
            .map(str::to_string)
            .collect()
    }

    fn gemini(id: &str, env: Value, config: Value) -> Provider {
        Provider::with_id(
            id.to_string(),
            id.to_uppercase(),
            json!({ "env": env, "config": config }),
            None,
        )
    }

    fn gemini_a_vertex() -> [Provider; 2] {
        [
            gemini(
                "a",
                json!({
                    "GEMINI_API_KEY": "key-a",
                    "GOOGLE_GEMINI_BASE_URL": "https://a.example",
                    "GEMINI_MODEL": "m-a"
                }),
                json!({ "model": { "name": "m-a" } }),
            ),
            gemini(
                "vertex",
                json!({
                    "GOOGLE_GENAI_USE_VERTEXAI": "true",
                    "GOOGLE_CLOUD_PROJECT": "p"
                }),
                json!({}),
            ),
        ]
    }

    #[tokio::test]
    #[serial]
    async fn gemini_switch_replaces_only_key_fields_and_round_trips() {
        let _home = Home::new();
        seed_gemini(GEMINI_USER_ENV, GEMINI_USER_SETTINGS);
        let state = state_with(AppType::Gemini, &gemini_a_vertex(), "a").await;

        ProviderService::switch(&state, AppType::Gemini, "vertex").expect("to vertex");
        assert_eq!(
            gemini_env(),
            "# my notes\nGEMINI_SANDBOX=docker\nDEBUG=1\nGOOGLE_GENAI_USE_VERTEXAI=true\nGOOGLE_CLOUD_PROJECT=p\n"
        );
        assert_eq!(
            gemini_settings(),
            json!({
                "model": { "compressionThreshold": 0.5 },
                "security": { "auth": { "selectedType": "gemini-api-key" } },
                "mcpServers": { "fs": { "command": "fs" } }
            })
        );

        ProviderService::switch(&state, AppType::Gemini, "a").expect("back to a");
        let env = gemini_env();
        assert_eq!(gemini_user_lines(&env), gemini_user_lines(GEMINI_USER_ENV));
        for line in [
            "GEMINI_API_KEY=key-a",
            "GOOGLE_GEMINI_BASE_URL=https://a.example",
            "GEMINI_MODEL=m-a",
        ] {
            assert!(env.contains(line), "{env}");
        }
        assert!(!env.contains("VERTEX"), "{env}");
        assert_eq!(
            gemini_settings(),
            serde_json::from_str::<Value>(GEMINI_USER_SETTINGS).unwrap()
        );
        assert_eq!(direct(&state, &AppType::Gemini).as_deref(), Some("a"));
    }

    #[tokio::test]
    #[serial]
    async fn gemini_official_switch_selects_the_google_login() {
        let _home = Home::new();
        seed_gemini(GEMINI_USER_ENV, GEMINI_USER_SETTINGS);
        let [a, _] = gemini_a_vertex();
        let mut official = gemini("google", json!({}), json!({}));
        official.category = Some("official".to_string());
        let state = state_with(AppType::Gemini, &[a, official], "a").await;

        ProviderService::switch(&state, AppType::Gemini, "google").expect("to official");
        assert_eq!(gemini_env(), "# my notes\nGEMINI_SANDBOX=docker\nDEBUG=1\n");
        assert_eq!(
            gemini_settings()["security"]["auth"]["selectedType"],
            json!("oauth-personal")
        );
        assert!(gemini_settings()["model"].get("name").is_none());
    }

    #[tokio::test]
    #[serial]
    async fn gemini_proxy_contract_follows_the_route_model_and_skips_same_contract_routes() {
        let _home = Home::new();
        seed_gemini(GEMINI_USER_ENV, GEMINI_USER_SETTINGS);
        let [a, _] = gemini_a_vertex();
        let mut b = a.clone();
        b.id = "b".to_string();
        b.settings_config["env"]["GEMINI_API_KEY"] = json!("key-b");
        b.settings_config["env"]["GOOGLE_GEMINI_BASE_URL"] = json!("https://b.example");
        let state = state_with(AppType::Gemini, &[a, b], "a").await;

        enter(&state, &AppType::Gemini, false).await.expect("enter");
        let proxy_url = state.proxy_service.build_proxy_urls().await.unwrap().0;
        let env = gemini_env();
        assert!(env.contains("GEMINI_API_KEY=PROXY_MANAGED"), "{env}");
        assert!(
            env.contains(&format!("GOOGLE_GEMINI_BASE_URL={proxy_url}")),
            "{env}"
        );
        assert!(env.contains("GEMINI_MODEL=m-a"), "{env}");
        assert_eq!(gemini_user_lines(&env), gemini_user_lines(GEMINI_USER_ENV));

        // b's model name is the same as a's: identical contract, so client files are neither read
        // nor written.
        let before = fs::read(gemini_env_path()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(gemini_env_path(), fs::Permissions::from_mode(0o000)).unwrap();
        }
        ProviderService::switch(&state, AppType::Gemini, "b").expect("route to b");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(gemini_env_path(), fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(fs::read(gemini_env_path()).unwrap(), before);
        assert_eq!(in_use(&state, &AppType::Gemini).as_deref(), Some("b"));

        exit(&state, &AppType::Gemini).await.expect("exit");
        let env = gemini_env();
        assert!(env.contains("GEMINI_API_KEY=key-a"), "{env}");
        assert!(!env.contains(PROXY_TOKEN_PLACEHOLDER), "{env}");
        assert_eq!(gemini_user_lines(&env), gemini_user_lines(GEMINI_USER_ENV));
    }

    #[tokio::test]
    #[serial]
    async fn gemini_editor_saves_key_fields_to_the_row_and_global_edits_to_live() {
        let _home = Home::new();
        seed_gemini(GEMINI_USER_ENV, GEMINI_USER_SETTINGS);
        let state = state_with(AppType::Gemini, &gemini_a_vertex(), "a").await;

        let a = state.db.get_provider_by_id("a", "gemini").unwrap().unwrap();
        let view = ProviderService::editor_view(&state, AppType::Gemini, &a.settings_config, None)
            .expect("view");
        assert_eq!(view.settings["env"]["GEMINI_SANDBOX"], json!("docker"));
        assert_eq!(
            view.settings["config"]["mcpServers"]["fs"]["command"],
            json!("fs")
        );

        let mut edited = view.settings.clone();
        edited["env"]["GEMINI_API_KEY"] = json!("key-a2");
        edited["env"]["DEBUG"] = json!("2");
        edited["config"]["ui"] = json!({ "theme": "dark" });
        let mut row = a.clone();
        row.settings_config = edited;
        ProviderService::update_from_editor(
            &state,
            AppType::Gemini,
            Some("a"),
            row,
            Some(crate::services::provider::EditorSave {
                base: view.settings.clone(),
                draft: None,
                on_conflict: Default::default(),
            }),
        )
        .expect("save");

        let env = gemini_env();
        assert!(
            env.contains("GEMINI_API_KEY=key-a2") && env.contains("DEBUG=2"),
            "{env}"
        );
        assert_eq!(gemini_settings()["ui"], json!({ "theme": "dark" }));
        let saved = state.db.get_provider_by_id("a", "gemini").unwrap().unwrap();
        assert_eq!(
            saved.settings_config["env"]["GEMINI_API_KEY"],
            json!("key-a2")
        );
        assert!(saved.settings_config["env"].get("DEBUG").is_none());
        assert!(saved.settings_config["config"].get("ui").is_none());

        // Editing the non-current vertex: live's key fields are untouched, global changes are
        // still written.
        let vertex = state
            .db
            .get_provider_by_id("vertex", "gemini")
            .unwrap()
            .unwrap();
        let view =
            ProviderService::editor_view(&state, AppType::Gemini, &vertex.settings_config, None)
                .expect("view vertex");
        assert!(view.settings["env"].get("GEMINI_API_KEY").is_none());
        let mut edited = view.settings.clone();
        edited["env"]["GOOGLE_CLOUD_PROJECT"] = json!("p2");
        edited["env"]["DEBUG"] = json!("3");
        let mut row = vertex.clone();
        row.settings_config = edited;
        ProviderService::update_from_editor(
            &state,
            AppType::Gemini,
            Some("vertex"),
            row,
            Some(crate::services::provider::EditorSave {
                base: view.settings,
                draft: None,
                on_conflict: Default::default(),
            }),
        )
        .expect("save vertex");
        let env = gemini_env();
        assert!(
            env.contains("GEMINI_API_KEY=key-a2") && env.contains("DEBUG=3"),
            "{env}"
        );
        assert!(!env.contains("GOOGLE_CLOUD_PROJECT"), "{env}");
        let saved = state
            .db
            .get_provider_by_id("vertex", "gemini")
            .unwrap()
            .unwrap();
        assert_eq!(
            saved.settings_config["env"]["GOOGLE_CLOUD_PROJECT"],
            json!("p2")
        );
    }

    // ===== Grok Build =====

    const GROK_USER_LIVE: &str = "# mine\n[ui]\ntheme = \"dark\"\n\n[model.mine]\nmodel = \"m\"\nname = \"Mine\"\n\n[mcp_servers.fs]\ncommand = \"fs\"\n";

    fn grok_path() -> std::path::PathBuf {
        crate::grok_config::get_grok_config_path()
    }

    fn seed_grok(text: &str) {
        fs::create_dir_all(grok_path().parent().unwrap()).unwrap();
        fs::write(grok_path(), text).unwrap();
    }

    fn grok_text() -> String {
        fs::read_to_string(grok_path()).unwrap()
    }

    fn grok_doc() -> toml::Table {
        toml::from_str(&grok_text()).unwrap()
    }

    /// The `[model.*]` table names in live (sorted).
    fn grok_tables() -> Vec<String> {
        grok_doc()
            .get("model")
            .and_then(|model| model.as_table())
            .map(|tables| tables.keys().cloned().collect())
            .unwrap_or_default()
    }

    fn grok_row(id: &str, table: &str, extra: &str) -> Provider {
        Provider::with_id(
            id.to_string(),
            id.to_uppercase(),
            json!({ "config": format!(
                "[models]\ndefault = \"{table}\"\n\n[model.\"{table}\"]\nmodel = \"{id}-model\"\nname = \"{id}\"\nbase_url = \"https://{id}.example/v1\"\napi_key = \"key-{id}\"\napi_backend = \"responses\"\ncontext_window = 500000\n{extra}"
            ) }),
            None,
        )
    }

    fn grok_official() -> Provider {
        let mut official = Provider::with_id(
            "grok-official".to_string(),
            "Grok Official".to_string(),
            json!({ "config": "" }),
            None,
        );
        official.category = Some("official".to_string());
        official
    }

    #[tokio::test]
    #[serial]
    async fn grok_switch_deletes_the_written_table_even_after_the_client_changed_the_default() {
        let _home = Home::new();
        seed_grok(GROK_USER_LIVE);
        let state = state_with(
            AppType::GrokBuild,
            &[grok_row("a", "grok-4.5", ""), grok_official()],
            "grok-official",
        )
        .await;

        ProviderService::switch(&state, AppType::GrokBuild, "a").expect("to a");
        assert_eq!(grok_doc()["models"]["default"].as_str(), Some("grok-4.5"));
        assert_eq!(grok_tables(), vec!["grok-4.5", "mine"]);

        // Grok's /settings changed the default model to the built-in grok-4.6.
        let changed = grok_text().replace("default = \"grok-4.5\"", "default = \"grok-4.6\"");
        fs::write(grok_path(), changed).unwrap();

        ProviderService::switch(&state, AppType::GrokBuild, "grok-official").expect("to official");
        assert_eq!(grok_tables(), vec!["mine"], "{}", grok_text());
        assert!(grok_doc().get("models").is_none(), "{}", grok_text());
        assert!(grok_text().starts_with("# mine\n[ui]\ntheme = \"dark\"\n"));

        // Switching back still works.
        ProviderService::switch(&state, AppType::GrokBuild, "a").expect("back to a");
        assert_eq!(grok_tables(), vec!["grok-4.5", "mine"]);
    }

    #[tokio::test]
    #[serial]
    async fn grok_table_keys_follow_the_provider_and_renames_replace_the_old_table() {
        let _home = Home::new();
        seed_grok(GROK_USER_LIVE);
        let state = state_with(
            AppType::GrokBuild,
            &[
                grok_row("a", "grok-4.5", "reasoning_summary = \"none\"\n"),
                grok_row("b", "b", ""),
            ],
            "b",
        )
        .await;

        ProviderService::switch(&state, AppType::GrokBuild, "a").expect("to a");
        assert_eq!(
            grok_doc()["model"]["grok-4.5"]["reasoning_summary"].as_str(),
            Some("none")
        );
        ProviderService::switch(&state, AppType::GrokBuild, "b").expect("to b");
        assert_eq!(grok_tables(), vec!["b", "mine"]);
        assert!(
            !grok_text().contains("reasoning_summary"),
            "{}",
            grok_text()
        );

        // Edit the current provider and rename the table from b to grok-4.6: only the new table
        // remains in live.
        let mut b = state
            .db
            .get_provider_by_id("b", "grokbuild")
            .unwrap()
            .unwrap();
        b.settings_config = grok_row("b", "grok-4.6", "").settings_config;
        ProviderService::update(&state, AppType::GrokBuild, Some("b"), b).expect("rename");
        assert_eq!(grok_tables(), vec!["grok-4.6", "mine"]);
        assert_eq!(grok_doc()["models"]["default"].as_str(), Some("grok-4.6"));
    }

    #[tokio::test]
    #[serial]
    async fn grok_without_a_write_record_infers_the_table_an_older_version_wrote() {
        let _home = Home::new();
        // The old version wrote a's row wholesale into live: the new version has no write record.
        let a = grok_row("a", "grok-4.5", "");
        let old = format!(
            "{}\n{}",
            a.settings_config["config"].as_str().unwrap(),
            GROK_USER_LIVE
        );
        seed_grok(&old);
        let state = state_with(AppType::GrokBuild, &[a, grok_row("b", "b", "")], "a").await;

        ProviderService::switch(&state, AppType::GrokBuild, "b").expect("to b");
        assert_eq!(grok_tables(), vec!["b", "mine"], "{}", grok_text());
        assert_eq!(
            state::written(&DeviceStore::for_device(), "grokbuild")
                .unwrap()
                .unwrap()
                .tables,
            vec!["b".to_string()]
        );
    }

    #[tokio::test]
    #[serial]
    async fn grok_proxy_writes_the_route_table_through_the_engine() {
        let _home = Home::new();
        seed_grok(GROK_USER_LIVE);
        let state = state_with(
            AppType::GrokBuild,
            &[
                grok_row("a", "grok-4.5", ""),
                grok_row("b", "b", ""),
                grok_official(),
            ],
            "a",
        )
        .await;
        ProviderService::switch(&state, AppType::GrokBuild, "a").expect("direct a");

        enter(&state, &AppType::GrokBuild, false)
            .await
            .expect("enter");
        let proxy_url = state.proxy_service.build_proxy_urls().await.unwrap().0;
        let doc = grok_doc();
        let table = &doc["model"]["grok-4.5"];
        assert_eq!(table["api_key"].as_str(), Some(PROXY_TOKEN_PLACEHOLDER));
        assert_eq!(
            table["base_url"].as_str(),
            Some(format!("{proxy_url}/grokbuild/v1").as_str())
        );

        // Change to a route with a different table name: the old proxy table is deleted according
        // to the write record.
        ProviderService::switch(&state, AppType::GrokBuild, "b").expect("route to b");
        assert_eq!(grok_tables(), vec!["b", "mine"]);
        assert!(
            ProviderService::switch(&state, AppType::GrokBuild, "grok-official").is_err(),
            "the official account cannot be routed"
        );

        exit(&state, &AppType::GrokBuild).await.expect("exit");
        assert_eq!(grok_tables(), vec!["grok-4.5", "mine"]);
        assert_eq!(
            grok_doc()["model"]["grok-4.5"]["api_key"].as_str(),
            Some("key-a")
        );
        assert!(grok_text().contains("[mcp_servers.fs]"));
    }

    #[tokio::test]
    #[serial]
    async fn grok_switch_crash_rolls_forward_with_the_write_record() {
        let _home = Home::new();
        seed_grok(GROK_USER_LIVE);
        let state = state_with(
            AppType::GrokBuild,
            &[grok_row("a", "grok-4.5", ""), grok_row("b", "b", "")],
            "a",
        )
        .await;
        ProviderService::switch(&state, AppType::GrokBuild, "a").expect("direct a");

        for point in ["published:0", "target"] {
            ProviderService::switch(&state, AppType::GrokBuild, "a").expect("reset");
            failpoint::crash_at(Some(point));
            let crashed = ProviderService::switch(&state, AppType::GrokBuild, "b");
            failpoint::crash_at(None);
            assert!(crashed.is_err(), "{point}");

            crate::mode::operation::recover_on_startup(&state.db);
            assert_eq!(grok_tables(), vec!["b", "mine"], "{point}");
            assert_eq!(direct(&state, &AppType::GrokBuild).as_deref(), Some("b"));
            assert_eq!(
                state::written(&DeviceStore::for_device(), "grokbuild")
                    .unwrap()
                    .unwrap()
                    .tables,
                vec!["b".to_string()],
                "{point}"
            );
        }
    }

    #[tokio::test]
    #[serial]
    async fn grok_editor_saves_the_table_to_the_row_and_global_edits_to_live() {
        let _home = Home::new();
        seed_grok(GROK_USER_LIVE);
        let state = state_with(
            AppType::GrokBuild,
            &[grok_row("a", "grok-4.5", ""), grok_row("b", "b", "")],
            "a",
        )
        .await;
        ProviderService::switch(&state, AppType::GrokBuild, "a").expect("direct a");

        let a = state
            .db
            .get_provider_by_id("a", "grokbuild")
            .unwrap()
            .unwrap();
        let view =
            ProviderService::editor_view(&state, AppType::GrokBuild, &a.settings_config, None)
                .expect("view");
        let shown = view.settings["config"].as_str().unwrap().to_string();
        assert!(
            shown.contains("[model.mine]") && shown.contains("key-a"),
            "{shown}"
        );

        let edited = shown
            .replace("theme = \"dark\"", "theme = \"light\"")
            .replace("a-model", "a-model-2");
        let mut row = a.clone();
        row.settings_config = json!({ "config": edited });
        ProviderService::update_from_editor(
            &state,
            AppType::GrokBuild,
            Some("a"),
            row,
            Some(crate::services::provider::EditorSave {
                base: view.settings,
                draft: None,
                on_conflict: Default::default(),
            }),
        )
        .expect("save");

        let doc = grok_doc();
        assert_eq!(doc["ui"]["theme"].as_str(), Some("light"));
        assert_eq!(
            doc["model"]["grok-4.5"]["model"].as_str(),
            Some("a-model-2")
        );
        let saved = state
            .db
            .get_provider_by_id("a", "grokbuild")
            .unwrap()
            .unwrap();
        let row_text = saved.settings_config["config"].as_str().unwrap();
        assert!(row_text.contains("a-model-2"), "{row_text}");
        assert!(
            !row_text.contains("[ui]") && !row_text.contains("[model.mine]"),
            "{row_text}"
        );
    }

    // ---------- Add dialog: same rules as the editor ----------

    async fn state_without_providers() -> AppState {
        let db = Arc::new(Database::memory().expect("memory db"));
        db.update_proxy_config(ProxyConfig {
            listen_port: 0,
            ..Default::default()
        })
        .await
        .expect("ephemeral port");
        AppState::new(db)
    }

    fn add_from_editor(
        state: &AppState,
        app: AppType,
        mut row: Provider,
        edited: Value,
        base: Value,
    ) -> Result<bool, AppError> {
        // Same as the add dialog: `row` is a draft projected into `base`.
        let draft = std::mem::replace(&mut row.settings_config, edited);
        ProviderService::add_from_editor(
            state,
            app,
            row,
            true,
            Some(crate::services::provider::EditorSave {
                base,
                draft: Some(draft),
                on_conflict: Default::default(),
            }),
        )
    }

    #[tokio::test]
    #[serial]
    async fn codex_add_dialog_saves_key_fields_to_the_row_and_global_edits_to_live() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(CODEX_USER_LIVE, None);
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;

        // Adding c: what is shown is config.toml after switching to c, with the global part
        // coming from live.
        let draft = codex_row("c", "https://c.example/v1", "");
        let view =
            ProviderService::editor_view(&state, AppType::Codex, &draft.settings_config, None)
                .expect("view c");
        let shown = view.settings["config"].as_str().unwrap().to_string();
        assert!(
            shown.contains("gpt-c") && shown.contains("approval_policy"),
            "{shown}"
        );
        let mut edited = view.settings.clone();
        edited["config"] = json!(shown.replace("\"on-request\"", "\"never\""));
        add_from_editor(&state, AppType::Codex, draft, edited, view.settings).expect("add c");

        let live = codex_text();
        assert!(live.contains("approval_policy = \"never\""), "{live}");
        assert_eq!(codex_doc()["model"].as_str(), Some("gpt-a"), "{live}");
        let c = state.db.get_provider_by_id("c", "codex").unwrap().unwrap();
        let c_config = c.settings_config["config"].as_str().unwrap();
        assert!(
            c_config.contains("gpt-c") && !c_config.contains("approval_policy"),
            "{c_config}"
        );
        assert_eq!(
            c.meta.as_ref().and_then(|meta| meta.common_config_enabled),
            Some(true)
        );
    }

    /// The add dialog's base already has the preset applied: exclusive fields from the preset
    /// belong to the new provider, and those the user wrote into live don't.
    #[tokio::test]
    #[serial]
    async fn codex_add_dialog_keeps_the_users_exclusive_fields_out_of_the_new_row() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(
            &CODEX_USER_LIVE.replace(
                "model = \"gpt-a\"\n",
                "model = \"gpt-a\"\nmodel_verbosity = \"high\"\n",
            ),
            None,
        );
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;

        let draft = codex_row(
            "c",
            "https://c.example/v1",
            "model_auto_compact_token_limit = 90000\n",
        );
        let view =
            ProviderService::editor_view(&state, AppType::Codex, &draft.settings_config, None)
                .expect("view c");
        let shown = view.settings["config"].as_str().unwrap();
        assert!(
            shown.contains("model_verbosity") && shown.contains("model_auto_compact_token_limit"),
            "{shown}"
        );
        add_from_editor(
            &state,
            AppType::Codex,
            draft,
            view.settings.clone(),
            view.settings,
        )
        .expect("add c");

        let c = state.db.get_provider_by_id("c", "codex").unwrap().unwrap();
        let c_config = c.settings_config["config"].as_str().unwrap();
        assert!(
            c_config.contains("model_auto_compact_token_limit = 90000")
                && !c_config.contains("model_verbosity"),
            "{c_config}"
        );
    }

    #[tokio::test]
    #[serial]
    async fn gemini_add_dialog_first_provider_writes_key_fields_and_sets_the_pointer() {
        let _home = Home::new();
        seed_gemini(GEMINI_USER_ENV, GEMINI_USER_SETTINGS);
        let state = state_without_providers().await;

        let draft = Provider::with_id(
            "c".to_string(),
            "C".to_string(),
            json!({ "env": {
                "GEMINI_API_KEY": "key-c",
                "GOOGLE_GEMINI_BASE_URL": "https://c.example",
                "GEMINI_MODEL": "m-c",
            }, "config": {} }),
            None,
        );
        let view =
            ProviderService::editor_view(&state, AppType::Gemini, &draft.settings_config, None)
                .expect("view c");
        assert_eq!(view.settings["env"]["GEMINI_SANDBOX"], json!("docker"));
        let mut edited = view.settings.clone();
        edited["env"]["DEBUG"] = json!("5");
        edited["config"]["ui"] = json!({ "theme": "dark" });
        add_from_editor(&state, AppType::Gemini, draft, edited, view.settings).expect("add c");

        let env = gemini_env();
        assert!(
            env.contains("GEMINI_API_KEY=key-c")
                && env.contains("GEMINI_MODEL=m-c")
                && env.contains("DEBUG=5")
                && env.contains("# my notes"),
            "{env}"
        );
        assert_eq!(gemini_settings()["ui"], json!({ "theme": "dark" }));
        assert_eq!(
            crate::mode::current::provider_for(
                &state.db,
                &AppType::Gemini,
                crate::mode::current::Purpose::Direct
            )
            .unwrap()
            .as_deref(),
            Some("c")
        );
        let c = state.db.get_provider_by_id("c", "gemini").unwrap().unwrap();
        assert!(c.settings_config["env"].get("DEBUG").is_none());
        assert!(c.settings_config["config"].get("ui").is_none());
    }

    #[tokio::test]
    #[serial]
    async fn grok_add_dialog_first_provider_records_the_written_table() {
        let _home = Home::new();
        seed_grok(GROK_USER_LIVE);
        let state = state_without_providers().await;

        let draft = grok_row("a", "grok-4.5", "");
        let view =
            ProviderService::editor_view(&state, AppType::GrokBuild, &draft.settings_config, None)
                .expect("view a");
        let shown = view.settings["config"].as_str().unwrap().to_string();
        assert!(
            shown.contains("[model.mine]") && shown.contains("key-a"),
            "{shown}"
        );
        let edited = json!({ "config": shown.replace("theme = \"dark\"", "theme = \"light\"") });
        add_from_editor(&state, AppType::GrokBuild, draft, edited, view.settings).expect("add a");

        let doc = grok_doc();
        assert_eq!(doc["ui"]["theme"].as_str(), Some("light"));
        assert_eq!(doc["models"]["default"].as_str(), Some("grok-4.5"));
        assert_eq!(grok_tables(), vec!["grok-4.5", "mine"]);
        let written = crate::mode::state::written(&DeviceStore::for_device(), "grokbuild")
            .unwrap()
            .expect("write record");
        assert_eq!(written.tables, vec!["grok-4.5".to_string()]);
        let a = state
            .db
            .get_provider_by_id("a", "grokbuild")
            .unwrap()
            .unwrap();
        let row_text = a.settings_config["config"].as_str().unwrap();
        assert!(
            !row_text.contains("[ui]") && !row_text.contains("[model.mine]"),
            "{row_text}"
        );

        // The second added provider doesn't touch live's key fields.
        let draft = grok_row("b", "b", "");
        let view =
            ProviderService::editor_view(&state, AppType::GrokBuild, &draft.settings_config, None)
                .expect("view b");
        let edited = view.settings.clone();
        add_from_editor(&state, AppType::GrokBuild, draft, edited, view.settings).expect("add b");
        assert_eq!(grok_doc()["models"]["default"].as_str(), Some("grok-4.5"));
        assert_eq!(grok_tables(), vec!["grok-4.5", "mine"]);
    }

    // ---- Stack models (`mode::stack`) ----

    fn stack_rows() -> [Provider; 3] {
        [
            claude("a", "https://a.example", json!({})),
            claude(
                "kimi",
                "https://kimi.example",
                json!({
                    "ANTHROPIC_MODEL": "kimi-k3",
                    "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "128000"
                }),
            ),
            claude(
                "zhipu",
                "https://zhipu.example",
                json!({ "ANTHROPIC_MODEL": "glm-5.2[1M]" }),
            ),
        ]
    }

    #[test]
    fn the_global_window_never_exceeds_the_smallest_stack_model() {
        let window = |models: Value| {
            let mut row = claude("p", "https://p.example", json!({}));
            row.meta = Some(crate::provider::ProviderMeta {
                stack_models: serde_json::from_value(models).unwrap(),
                ..Default::default()
            });
            stack_window(&stack::claude_models("p", &row))
        };
        let savant = json!({ "model": "subq-savant", "contextWindow": 4_000_000 });
        let one_m = json!({ "model": "big", "oneM": true });
        let small = json!({ "model": "small", "contextWindow": 400_000 });
        assert_eq!(window(json!([savant])), Some(4_000_000));
        assert_eq!(window(json!([savant, one_m])), None);
        assert_eq!(window(json!([savant, one_m, small])), Some(400_000));
        assert_eq!(window(json!([savant, { "model": "unknown" }])), None);
        assert_eq!(
            window(json!([{ "model": "m", "contextWindow": 200_000 }])),
            Some(200_000)
        );
        assert_eq!(window(json!([])), None);
    }

    fn stack_state() -> StackState {
        state::stack(&DeviceStore::for_device(), "claude").unwrap()
    }

    /// The model discovery switch the user may have turned on themselves (aggregation mode no
    /// longer writes it).
    const DISCOVERY_ENV: &str = "CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY";

    /// Stack model ids listed in `/model`; `None` when there is no `modelPicker`.
    fn picker() -> Option<Vec<String>> {
        let picker = settings().get(CLAUDE_MODEL_PICKER)?.clone();
        assert_eq!(picker["replaceBuiltInOptions"], true, "{picker}");
        Some(
            picker["options"]
                .as_array()
                .expect("options")
                .iter()
                .map(|row| row["model"].as_str().expect("model").to_string())
                .collect(),
        )
    }

    async fn set_member(state: &AppState, id: &str, enabled: bool) -> Vec<StackMemberView> {
        set_stack_member(state, &AppType::Claude, id, enabled)
            .await
            .unwrap_or_else(|error| panic!("set {id}={enabled}: {error:?}"));
        stack_views(state, &AppType::Claude).unwrap().members
    }

    #[tokio::test]
    #[serial]
    async fn stack_models_join_the_claude_contract_and_leave_with_it() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        enter(&state, &AppType::Claude, true).await.expect("enter");
        let only_default_bytes = fs::read(settings_path()).unwrap();
        let only_default_contract = mode(&AppType::Claude).contract.unwrap();

        // When entering Stack mode the default provider (a) is already in the member list and is
        // published as usual; all four tiers point to its first model.
        assert_eq!(stack_state().members, vec!["a"]);
        assert_eq!(
            picker(),
            Some(vec!["ccs-claude-a--claude-sonnet-4-6".to_string()])
        );
        let options = &settings()[CLAUDE_MODEL_PICKER]["options"][0];
        assert_eq!(options["label"], "claude-sonnet-4-6（A）");
        assert_eq!(options["description"], "claude-sonnet-4-6 · 200K");
        let env = settings()["env"].clone();
        assert!(env.get(DISCOVERY_ENV).is_none(), "{env}");
        for role in ["HAIKU", "SONNET", "OPUS", "FABLE"] {
            assert_eq!(
                env[format!("ANTHROPIC_DEFAULT_{role}_MODEL")],
                "ccs-claude-a--claude-sonnet-4-6",
                "{role}"
            );
            assert_eq!(
                env[format!("ANTHROPIC_DEFAULT_{role}_MODEL_NAME")],
                "claude-sonnet-4-6",
                "{role}"
            );
        }
        let views = set_member(&state, "kimi", true).await;
        assert_eq!(views.len(), 2);
        assert!(views[0].route);
        assert_eq!(views[0].model_ids, vec!["ccs-claude-a--claude-sonnet-4-6"]);
        assert_eq!(stack_state().key_of("kimi"), Some("kimi"));
        assert_eq!(views[1].model_ids, vec!["ccs-claude-kimi--kimi-k3"]);
        assert_eq!(
            picker(),
            Some(vec![
                "ccs-claude-a--claude-sonnet-4-6".to_string(),
                "ccs-claude-kimi--kimi-k3".to_string(),
            ])
        );
        let env = settings()["env"].clone();
        assert_eq!(env[CLAUDE_MAX_CONTEXT_ENV], "128000");
        assert_eq!(
            env["ANTHROPIC_DEFAULT_SONNET_MODEL"],
            "ccs-claude-a--claude-sonnet-4-6"
        );
        assert_eq!(
            mode(&AppType::Claude).contract.unwrap().exclusive[CLAUDE_MAX_CONTEXT_ENV],
            "128000"
        );

        // 1M Stack models don't affect MAX.
        set_member(&state, "zhipu", true).await;
        assert_eq!(settings()["env"][CLAUDE_MAX_CONTEXT_ENV], "128000");
        set_member(&state, "kimi", false).await;
        assert_eq!(
            picker(),
            Some(vec![
                "ccs-claude-a--claude-sonnet-4-6".to_string(),
                "ccs-claude-zhipu--glm-5.2[1M]".to_string(),
            ])
        );
        let env = settings()["env"].clone();
        assert!(env.get(CLAUDE_MAX_CONTEXT_ENV).is_none(), "{env}");

        // Only the default provider left: client files and contract return to how they were right
        // after entering, and the registry is kept.
        set_member(&state, "zhipu", false).await;
        assert_eq!(fs::read(settings_path()).unwrap(), only_default_bytes);
        assert_eq!(
            mode(&AppType::Claude).contract.unwrap(),
            only_default_contract
        );
        let stack = stack_state();
        assert_eq!(stack.members, vec!["a"]);
        assert_eq!(stack.key_of("kimi"), Some("kimi"));
        assert_eq!(stack.key_of("zhipu"), Some("zhipu"));

        exit(&state, &AppType::Claude).await.expect("exit");
        assert_back_to_user_settings();
    }

    #[tokio::test]
    #[serial]
    async fn a_users_own_model_discovery_switch_survives_switches_and_proxy_mode() {
        let _home = Home::new();
        let mut user: Value = serde_json::from_str(USER_SETTINGS).unwrap();
        user["env"][DISCOVERY_ENV] = json!("1");
        seed_settings(&serde_json::to_string_pretty(&user).unwrap());
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        let discovery = || settings()["env"].get(DISCOVERY_ENV).cloned();

        ProviderService::switch(&state, AppType::Claude, "kimi").expect("direct kimi");
        assert_eq!(discovery(), Some(json!("1")));
        enter(&state, &AppType::Claude, false).await.expect("enter");
        exit(&state, &AppType::Claude).await.expect("exit");
        assert_eq!(discovery(), Some(json!("1")), "no stacked models");
    }

    /// `modelPicker` is a key field: in aggregation mode it is replaced with the Stack model list
    /// and the user's own configuration isn't kept; leaving aggregation mode (exiting the proxy,
    /// direct switch) clears it.
    #[tokio::test]
    #[serial]
    async fn the_stack_model_picker_replaces_a_users_own_and_leaves_with_stack_mode() {
        let _home = Home::new();
        let mut user: Value = serde_json::from_str(USER_SETTINGS).unwrap();
        user[CLAUDE_MODEL_PICKER] = json!({ "options": [{ "model": "mine" }] });
        seed_settings(&serde_json::to_string_pretty(&user).unwrap());
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;

        enter(&state, &AppType::Claude, true).await.expect("enter");
        assert_eq!(
            picker(),
            Some(vec!["ccs-claude-a--claude-sonnet-4-6".to_string()])
        );

        exit(&state, &AppType::Claude).await.expect("exit");
        assert!(settings().get(CLAUDE_MODEL_PICKER).is_none());
        assert_back_to_user_settings();
    }

    #[tokio::test]
    #[serial]
    async fn stack_models_leave_the_client_file_on_exit_and_come_back_on_enter() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;

        // Not in proxy mode: only store the member list, client files untouched.
        set_member(&state, "kimi", true).await;
        assert_eq!(fs::read_to_string(settings_path()).unwrap(), USER_SETTINGS);
        assert!(stack_state().is_member("kimi"));

        enter(&state, &AppType::Claude, true).await.expect("enter");
        assert!(picker().is_some());
        assert_eq!(settings()["env"][CLAUDE_MAX_CONTEXT_ENV], "128000");

        exit(&state, &AppType::Claude).await.expect("exit");
        assert_back_to_user_settings();
        assert!(
            stack_state().is_member("kimi"),
            "the list outlives proxy mode"
        );
    }

    #[tokio::test]
    #[serial]
    async fn the_default_leads_the_aliases_and_repeating_a_target_changes_nothing() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        enter(&state, &AppType::Claude, true).await.expect("enter");
        let before = fs::read(settings_path()).unwrap();

        // The routed provider is already in the list: adding it again changes nothing.
        let views = set_member(&state, "a", true).await;
        assert_eq!(views.len(), 1);
        assert_eq!(fs::read(settings_path()).unwrap(), before);

        set_member(&state, "kimi", true).await;
        let with_kimi = fs::read(settings_path()).unwrap();
        set_member(&state, "kimi", true).await;
        assert_eq!(fs::read(settings_path()).unwrap(), with_kimi);
        assert_eq!(stack_state().members, vec!["a", "kimi"]);

        // Change the default to kimi, which is in the list: the four tiers follow to kimi's first
        // model, and both providers are published as usual.
        ProviderService::switch(&state, AppType::Claude, "kimi").expect("switch route");
        assert!(picker().is_some());
        let env = settings()["env"].clone();
        assert_eq!(env[CLAUDE_MAX_CONTEXT_ENV], "128000");
        assert_eq!(
            env["ANTHROPIC_DEFAULT_OPUS_MODEL"],
            "ccs-claude-kimi--kimi-k3"
        );
        assert_eq!(env["ANTHROPIC_DEFAULT_OPUS_MODEL_NAME"], "kimi-k3");
        let views = stack_views(&state, &AppType::Claude).unwrap().members;
        let published: Vec<(&str, bool, usize)> = views
            .iter()
            .map(|view| (view.provider_id.as_str(), view.route, view.model_ids.len()))
            .collect();
        assert_eq!(published, vec![("a", false, 1), ("kimi", true, 1)]);
    }

    #[tokio::test]
    #[serial]
    async fn routing_mode_and_stack_mode_share_the_list() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        set_member(&state, "kimi", true).await;

        // Routing mode: nothing is published even though the member list exists.
        enter(&state, &AppType::Claude, false)
            .await
            .expect("routing");
        assert_eq!(picker(), None);
        assert!(!stack_views(&state, &AppType::Claude).unwrap().active);

        // Switching to Stack mode while already in proxy mode: the default provider is added to
        // the list and the others are published.
        enter(&state, &AppType::Claude, true)
            .await
            .expect("stack mode");
        assert!(picker().is_some());
        assert!(stack_views(&state, &AppType::Claude).unwrap().active);
        assert_eq!(stack_state().members, vec!["kimi", "a"]);

        // Switching back to routing mode: the list is kept, and the Stack models are removed from
        // the client.
        enter(&state, &AppType::Claude, false)
            .await
            .expect("routing again");
        assert_eq!(picker(), None);
        assert_eq!(stack_state().members, vec!["kimi", "a"]);
        assert!(!stack_state().enabled);

        // Exit and re-enter in Stack mode: the member list is restored as it was.
        exit(&state, &AppType::Claude).await.expect("exit");
        assert_back_to_user_settings();
        enter(&state, &AppType::Claude, true)
            .await
            .expect("stack mode again");
        assert!(picker().is_some());
        assert_eq!(stack_state().members, vec!["kimi", "a"]);
    }

    #[tokio::test]
    #[serial]
    async fn entering_with_a_picked_route_changes_target_and_mode_in_one_step() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        let view = || app_mode_view(&state, &AppType::Claude).expect("mode view");

        assert_eq!(view().mode, "direct");
        assert_eq!(view().direct_provider_id.as_deref(), Some("a"));

        // Direct → routing, routing to the provider chosen in the confirmation dialog; the direct
        // pointer doesn't move.
        enter_with_route(&state, &AppType::Claude, false, Some("kimi"))
            .await
            .expect("route to kimi");
        assert_eq!(view().mode, "route");
        assert_eq!(view().route_provider_id.as_deref(), Some("kimi"));
        assert_eq!(view().direct_provider_id.as_deref(), Some("a"));

        // Routing → Stack with a different default provider: written in one go under the same
        // lock, without going through direct.
        enter_with_route(&state, &AppType::Claude, true, Some("zhipu"))
            .await
            .expect("stack with zhipu");
        assert_eq!(view().mode, "stack");
        assert_eq!(view().route_provider_id.as_deref(), Some("zhipu"));
        assert!(stack_state().members.contains(&"zhipu".to_string()));

        // Back to direct: the routing target is kept and reused on the next entry.
        exit(&state, &AppType::Claude).await.expect("exit");
        assert_eq!(view().mode, "direct");
        assert_eq!(view().route_provider_id.as_deref(), Some("zhipu"));
        assert_back_to_user_settings();

        // A nonexistent provider was selected: nothing changes.
        enter_with_route(&state, &AppType::Claude, false, Some("missing"))
            .await
            .expect_err("unknown provider");
        assert_eq!(view().mode, "direct");
    }

    #[tokio::test]
    #[serial]
    async fn setting_the_route_in_direct_mode_only_records_it() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let mut official = claude("official", "https://api.anthropic.com", json!({}));
        official.category = Some("official".to_string());
        let [a, kimi, zhipu] = stack_rows();
        let state = state_with(AppType::Claude, &[a, kimi, zhipu, official], "a").await;
        let view = || app_mode_view(&state, &AppType::Claude).expect("mode view");

        // Direct mode: only record the pointer. Mode, direct pointer, member list and client
        // files are all untouched.
        set_route(&state, &AppType::Claude, "kimi")
            .await
            .expect("remember kimi");
        assert_eq!(view().mode, "direct");
        assert_eq!(view().route_provider_id.as_deref(), Some("kimi"));
        assert_eq!(view().direct_provider_id.as_deref(), Some("a"));
        assert_eq!(in_use(&state, &AppType::Claude).as_deref(), Some("a"));
        assert!(stack_state().is_empty());
        assert_back_to_user_settings();

        // A nonexistent one, or an official subscription that can't go through the proxy:
        // rejected, and the recorded one stays.
        set_route(&state, &AppType::Claude, "missing")
            .await
            .expect_err("unknown provider");
        set_route(&state, &AppType::Claude, "official")
            .await
            .expect_err("official subscription");
        assert_eq!(view().route_provider_id.as_deref(), Some("kimi"));

        // Entering aggregation mode reuses the recorded one: it is the default and is added to
        // the list.
        enter(&state, &AppType::Claude, true).await.expect("enter");
        assert_eq!(view().mode, "stack");
        assert_eq!(view().route_provider_id.as_deref(), Some("kimi"));
        assert_eq!(stack_state().members, vec!["kimi"]);

        // Already in aggregation mode: change the default right away, and the new default is also
        // added to the list.
        set_route(&state, &AppType::Claude, "zhipu")
            .await
            .expect("set default");
        assert_eq!(in_use(&state, &AppType::Claude).as_deref(), Some("zhipu"));
        assert_eq!(stack_state().members, vec!["kimi", "zhipu"]);
        exit(&state, &AppType::Claude).await.expect("exit");
        assert_back_to_user_settings();
    }

    #[tokio::test]
    #[serial]
    async fn the_default_cannot_be_removed_and_a_new_default_joins_the_list() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        enter(&state, &AppType::Claude, true).await.expect("enter");

        let error = set_stack_member(&state, &AppType::Claude, "a", false)
            .await
            .expect_err("the default");
        assert!(!error.partial);
        assert_eq!(stack_state().members, vec!["a"]);

        // Making a not-yet-added provider the default (for example clicked in the tray): it is
        // added to the list, the previous default stays in the list and can be removed later. The
        // four tiers point to the new default's first model: for a 1M model three tiers carry the
        // marker, haiku doesn't.
        ProviderService::switch(&state, AppType::Claude, "zhipu").expect("set default");
        assert_eq!(stack_state().members, vec!["a", "zhipu"]);
        assert!(picker().is_some());
        let env = settings()["env"].clone();
        assert_eq!(
            env["ANTHROPIC_DEFAULT_SONNET_MODEL"],
            "ccs-claude-zhipu--glm-5.2[1M]"
        );
        assert_eq!(
            env["ANTHROPIC_DEFAULT_HAIKU_MODEL"],
            "ccs-claude-zhipu--glm-5.2"
        );
        let with_a = settings();
        set_member(&state, "a", false).await;
        assert_eq!(stack_state().members, vec!["zhipu"]);
        assert_eq!(
            picker(),
            Some(vec!["ccs-claude-zhipu--glm-5.2[1M]".to_string()])
        );
        let env = settings()["env"].clone();
        assert_eq!(env, with_a["env"], "a is not the default any more");
    }

    #[tokio::test]
    #[serial]
    async fn changing_the_main_page_switch_sends_apps_in_the_other_mode_back_to_direct() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        set_member(&state, "kimi", true).await;
        enter(&state, &AppType::Claude, true).await.expect("enter");

        // Before changing the show-routing switch, apps in Stack mode fall back to direct; those
        // in routing mode are untouched.
        assert!(exit_apps_in_mode(&state, false).await.unwrap().is_empty());
        assert!(current::is_proxy(&AppType::Claude));
        assert_eq!(
            exit_apps_in_mode(&state, true).await.unwrap(),
            vec!["claude"]
        );
        assert!(!current::is_proxy(&AppType::Claude));
        assert_back_to_user_settings();
        assert_eq!(stack_state().members, vec!["kimi", "a"], "the list stays");
    }

    #[tokio::test]
    #[serial]
    async fn claude_desktop_model_mapping_keeps_the_server_running() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(
            AppType::Claude,
            &[claude("a", "https://a.example", json!({}))],
            "a",
        )
        .await;
        let mut mapping = Provider::with_id(
            "map".to_string(),
            "Map".to_string(),
            json!({ "env": { "ANTHROPIC_BASE_URL": "https://map.example" } }),
            None,
        );
        mapping.meta = Some(crate::provider::ProviderMeta {
            claude_desktop_mode: Some(crate::provider::ClaudeDesktopMode::Proxy),
            ..Default::default()
        });
        let desktop = AppType::ClaudeDesktop;
        state
            .db
            .save_provider(desktop.as_str(), &mapping)
            .expect("save mapping provider");
        crate::settings::set_current_provider(&desktop, Some("map")).expect("desktop current");

        // When Claude Code exits routing while Desktop is still using model mapping, the service
        // must not stop with it.
        enter(&state, &AppType::Claude, false).await.expect("enter");
        exit(&state, &AppType::Claude).await.expect("exit");
        assert!(state.proxy_service.is_running().await);

        // After the service was stopped manually, the next check (startup, switching, applying a
        // project) brings it up.
        state.proxy_service.stop().await.expect("stop");
        ensure_desktop_mapping_service(&state).await;
        assert!(state.proxy_service.is_running().await);

        // When switching away from a mapping card while Claude Code is still routing: the service
        // stays and is stopped when Claude Code exits routing.
        enter(&state, &AppType::Claude, false).await.expect("enter");
        crate::settings::set_current_provider(&desktop, None).expect("clear desktop current");
        state
            .db
            .delete_provider(desktop.as_str(), "map")
            .expect("drop mapping");
        sync_desktop_mapping_service(&state, true).await;
        assert!(state.proxy_service.is_running().await);
        exit(&state, &AppType::Claude).await.expect("exit");
        assert!(!state.proxy_service.is_running().await);

        // It wasn't a mapping card before the change either: a service the user started manually
        // on the settings page is left alone.
        state.proxy_service.start().await.expect("manual start");
        sync_desktop_mapping_service(&state, false).await;
        assert!(state.proxy_service.is_running().await);

        // Switching away from a mapping card with nobody using it: stop it along the way.
        sync_desktop_mapping_service(&state, true).await;
        assert!(!state.proxy_service.is_running().await);
    }

    #[tokio::test]
    #[serial]
    async fn changing_the_main_page_switch_with_nothing_to_exit_keeps_the_server() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        // All apps are direct and the service was started manually by the user (or Claude
        // Desktop's model mapping is using it).
        state.proxy_service.start().await.expect("start");

        assert!(exit_apps_in_mode(&state, true).await.unwrap().is_empty());
        assert!(state.proxy_service.is_running().await);
        state.proxy_service.stop().await.expect("stop");
    }

    #[tokio::test]
    #[serial]
    async fn a_failover_finishing_after_entering_stack_mode_is_dropped() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        enter(&state, &AppType::Claude, true).await.expect("enter");
        let before = fs::read(settings_path()).unwrap();

        // A routing request sent before entering Stack mode only now fails over to kimi
        // successfully.
        assert!(!record_failover_route(&state, &AppType::Claude, "kimi")
            .await
            .expect("record failover"));
        assert_eq!(in_use(&state, &AppType::Claude).as_deref(), Some("a"));
        assert_eq!(stack_state().members, vec!["a"]);
        assert_eq!(fs::read(settings_path()).unwrap(), before);
    }

    #[tokio::test]
    #[serial]
    async fn enabling_failover_cannot_move_the_default_in_stack_mode() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        enter(&state, &AppType::Claude, false)
            .await
            .expect("routing");
        set_member(&state, "kimi", true).await;

        // Entering Stack mode failed halfway: what is read outside the lock is still routing
        // mode; only after taking the switch lock and completing is it Stack mode.
        failpoint::crash_at(Some("published:0"));
        enter(&state, &AppType::Claude, true)
            .await
            .expect_err("crash");
        failpoint::crash_at(None);
        assert!(!crate::mode::stack::stack_mode_now(&AppType::Claude));

        switch_route_for_failover(&state, &AppType::Claude, "kimi")
            .await
            .expect_err("stack mode");
        assert!(crate::mode::stack::stack_mode_now(&AppType::Claude));
        assert_eq!(in_use(&state, &AppType::Claude).as_deref(), Some("a"));

        // Routing mode switches to P1 as usual.
        enter(&state, &AppType::Claude, false)
            .await
            .expect("routing");
        switch_route_for_failover(&state, &AppType::Claude, "kimi")
            .await
            .expect("switch");
        assert_eq!(in_use(&state, &AppType::Claude).as_deref(), Some("kimi"));
        state.proxy_service.stop().await.unwrap();
    }

    #[tokio::test]
    #[serial]
    async fn stack_mode_sends_default_requests_to_the_default_only() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        // Failover is on and there are other providers in the queue.
        let mut config = state.db.get_proxy_config_for_app("claude").await.unwrap();
        config.auto_failover_enabled = true;
        state.db.update_proxy_config_for_app(config).await.unwrap();
        for id in ["a", "kimi"] {
            state.db.add_to_failover_queue("claude", id).unwrap();
        }
        let proxy = crate::proxy::server::ProxyState::for_test(state.db.clone());
        let body = json!({ "model": "claude-sonnet-5", "messages": [] });
        let headers = axum::http::HeaderMap::new();
        let context = || {
            crate::proxy::handler_context::RequestContext::new(
                &proxy,
                &body,
                &headers,
                AppType::Claude,
                "Claude",
                "claude",
                None,
            )
        };
        let chain = |ctx: &crate::proxy::handler_context::RequestContext| {
            ctx.get_providers()
                .into_iter()
                .map(|provider| provider.id)
                .collect::<Vec<_>>()
        };

        enter(&state, &AppType::Claude, false)
            .await
            .expect("routing");
        let ctx = context().await.expect("routing context");
        assert_eq!(chain(&ctx), vec!["a", "kimi"]);
        assert!(ctx.app_config.auto_failover_enabled);

        enter(&state, &AppType::Claude, true)
            .await
            .expect("stack mode");
        let ctx = context().await.expect("stack mode context");
        assert_eq!(chain(&ctx), vec!["a"]);
        assert!(!ctx.app_config.auto_failover_enabled);
        // The queue is kept and resumes when returning to routing mode.
        assert_eq!(state.db.get_failover_queue("claude").unwrap().len(), 2);
    }

    #[tokio::test]
    #[serial]
    async fn official_accounts_cannot_be_stacked() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let mut official = claude("official", "https://api.anthropic.com", json!({}));
        official.category = Some("official".to_string());
        let rows = [claude("a", "https://a.example", json!({})), official];
        let state = state_with(AppType::Claude, &rows, "a").await;
        let error = set_stack_member(&state, &AppType::Claude, "official", true)
            .await
            .expect_err("official");
        assert!(!error.partial);
        assert!(stack_state().is_empty());
        let error = set_stack_member(&state, &AppType::Claude, "missing", true)
            .await
            .expect_err("missing");
        assert!(!error.partial);
    }

    #[tokio::test]
    #[serial]
    async fn a_failed_stack_change_says_whether_it_will_be_finished() {
        for (point, partial) in [
            ("pending", false),
            ("marked", true),
            ("published:0", true),
            ("target", true),
        ] {
            let _home = Home::new();
            seed_settings(USER_SETTINGS);
            let state = state_with(AppType::Claude, &stack_rows(), "a").await;
            enter(&state, &AppType::Claude, true).await.expect("enter");

            failpoint::crash_at(Some(point));
            let error = set_stack_member(&state, &AppType::Claude, "kimi", true)
                .await
                .expect_err(point);
            failpoint::crash_at(None);
            assert_eq!(error.partial, partial, "{point}: {error:?}");
            // Failure before the state is settled: the settled member list is still the old one.
            assert_eq!(
                stack_state().is_member("kimi"),
                point == "target",
                "{point}"
            );

            // Send the same target value again: first complete (or discard) the previous one,
            // then apply; either way the result is the new list.
            set_member(&state, "kimi", true).await;
            assert!(stack_state().is_member("kimi"), "{point}");
            assert!(picker().is_some(), "{point}");
            assert!(state::pending(&DeviceStore::for_device(), "claude")
                .unwrap()
                .is_none());
            state.proxy_service.stop().await.unwrap();
        }
    }

    #[tokio::test]
    #[serial]
    async fn operations_that_do_not_touch_the_list_keep_it() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        set_member(&state, "kimi", true).await;
        let stack = stack_state();

        // Rolling forward a pending without `stack` (written by an old version, or an operation
        // like changing route) doesn't clear the member list.
        commit_state(
            &state,
            &AppType::Claude,
            &PendingTarget::mode(mode(&AppType::Claude)),
        )
        .unwrap();
        enter(&state, &AppType::Claude, false).await.expect("enter");
        exit(&state, &AppType::Claude).await.expect("exit");
        assert_eq!(stack_state(), stack);
    }

    #[tokio::test]
    #[serial]
    async fn editing_or_deleting_an_stacked_provider_rewrites_the_contract() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        enter(&state, &AppType::Claude, true).await.expect("enter");
        set_member(&state, "kimi", true).await;

        let mut kimi = state
            .db
            .get_provider_by_id("kimi", "claude")
            .unwrap()
            .unwrap();
        kimi.settings_config["env"][CLAUDE_MAX_CONTEXT_ENV] = json!("64000");
        ProviderService::update(&state, AppType::Claude, None, kimi).expect("update kimi");
        assert_eq!(settings()["env"][CLAUDE_MAX_CONTEXT_ENV], "64000");

        ProviderService::delete(&state, AppType::Claude, "kimi").expect("delete kimi");
        let env = settings()["env"].clone();
        assert_eq!(
            picker(),
            Some(vec!["ccs-claude-a--claude-sonnet-4-6".to_string()]),
            "a still publishes"
        );
        assert!(env.get(CLAUDE_MAX_CONTEXT_ENV).is_none(), "{env}");
        assert!(state
            .db
            .get_provider_by_id("kimi", "claude")
            .unwrap()
            .is_none());
        let stack = stack_state();
        assert_eq!(stack.members, vec!["a"]);
        assert_eq!(stack.key_of("kimi"), Some("kimi"), "the key stays taken");
    }

    #[tokio::test]
    #[serial]
    async fn the_first_model_of_the_defaults_list_leads_the_aliases() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        enter(&state, &AppType::Claude, true).await.expect("enter");
        let mapped_contract = mode(&AppType::Claude).contract.unwrap();
        let sonnet = || settings()["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"].clone();
        assert_eq!(sonnet(), "ccs-claude-a--claude-sonnet-4-6");

        // List configured: the whole list is published as usual, and the first takes all four
        // tiers.
        let mut a = state.db.get_provider_by_id("a", "claude").unwrap().unwrap();
        a.meta.get_or_insert_with(Default::default).stack_models = serde_json::from_value(
            json!([{ "model": "a-vision", "displayName": "A Vision" }, { "model": "claude-sonnet-4-6" }]),
        )
        .unwrap();
        ProviderService::update(&state, AppType::Claude, None, a.clone()).expect("update a");
        let views = stack_views(&state, &AppType::Claude).unwrap().members;
        assert!(views[0].route);
        assert_eq!(
            views[0].model_ids,
            vec!["ccs-claude-a--a-vision", "ccs-claude-a--claude-sonnet-4-6"]
        );
        assert_eq!(sonnet(), "ccs-claude-a--a-vision");
        assert_eq!(
            settings()["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME"],
            "A Vision"
        );

        // Reordering changes the default model.
        a.meta
            .as_mut()
            .unwrap()
            .stack_models
            .as_mut()
            .unwrap()
            .reverse();
        ProviderService::update(&state, AppType::Claude, None, a.clone()).expect("reorder a");
        assert_eq!(sonnet(), "ccs-claude-a--claude-sonnet-4-6");

        // The user emptied the list: nothing is published, and the four tiers return to the
        // routing contract's form.
        a.meta.as_mut().unwrap().stack_models = Some(Vec::new());
        ProviderService::update(&state, AppType::Claude, None, a.clone()).expect("clear a");
        let views = stack_views(&state, &AppType::Claude).unwrap().members;
        assert!(views[0].model_ids.is_empty());
        assert!(!sonnet().as_str().unwrap().starts_with("ccs-claude-"));

        // No list configured: back to publishing by mapping, the first being `ANTHROPIC_MODEL`.
        a.meta.as_mut().unwrap().stack_models = None;
        ProviderService::update(&state, AppType::Claude, None, a).expect("unset a");
        assert_eq!(mode(&AppType::Claude).contract.unwrap(), mapped_contract);
    }

    #[tokio::test]
    #[serial]
    async fn routing_mode_keeps_the_claude_aliases() {
        let _home = Home::new();
        seed_settings(USER_SETTINGS);
        let state = state_with(AppType::Claude, &stack_rows(), "a").await;
        set_member(&state, "kimi", true).await;
        enter(&state, &AppType::Claude, false)
            .await
            .expect("routing");
        let env = settings()["env"].clone();
        assert_eq!(env["ANTHROPIC_DEFAULT_SONNET_MODEL"], "claude-sonnet-5");
        assert_eq!(env["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "claude-haiku-5-5");
        assert_eq!(picker(), None);
    }

    fn codex_native(id: &str, url: &str, extra: &str, catalog: Option<Value>) -> Provider {
        let mut provider = codex_row(id, url, extra);
        if let Some(catalog) = catalog {
            provider.settings_config["modelCatalog"] = catalog;
        }
        provider.meta = Some(crate::provider::ProviderMeta {
            api_format: Some("openai_responses".to_string()),
            ..Default::default()
        });
        provider
    }

    fn codex_stack_rows() -> [Provider; 3] {
        [
            codex_native(
                "a",
                "https://a.example/v1",
                "model_context_window = 200000\nmodel_auto_compact_token_limit = 150000\n",
                None,
            ),
            codex_native(
                "deepseek",
                "https://api.deepseek.com/v1",
                "",
                Some(json!({ "models": [
                    { "model": "deepseek-v4-pro", "displayName": "DeepSeek V4 Pro" }
                ]})),
            ),
            codex_native("zhipu", "https://open.bigmodel.cn/api/v1", "", None),
        ]
    }

    async fn set_codex_member(state: &AppState, id: &str, enabled: bool) -> Vec<StackMemberView> {
        set_stack_member(state, &AppType::Codex, id, enabled)
            .await
            .unwrap_or_else(|error| panic!("set {id}={enabled}: {error:?}"));
        stack_views(state, &AppType::Codex).unwrap().members
    }

    fn codex_catalog() -> Value {
        crate::config::read_json_file(&crate::codex_config::get_codex_model_catalog_path()).unwrap()
    }

    #[tokio::test]
    #[serial]
    async fn codex_stack_models_join_the_catalog_and_leave_with_it() {
        let _home = Home::new();
        seed_codex("approval_policy = \"on-request\"\n", None);
        let state = state_with(AppType::Codex, &codex_stack_rows(), "a").await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        let plain_text = codex_text();
        let plain_contract = mode(&AppType::Codex).contract.unwrap();
        assert_eq!(
            codex_doc()["model_context_window"].as_integer(),
            Some(200000)
        );

        // The default provider (a) is first in the member list and publishes nothing.
        let views = set_codex_member(&state, "deepseek", true).await;
        assert!(views[0].route);
        assert_eq!(views[1].model_ids, vec!["ccs-deepseek/deepseek-v4-pro"]);
        let doc = codex_doc();
        assert_eq!(
            doc["model"].as_str(),
            Some("gpt-a"),
            "the route keeps the default model"
        );
        assert_eq!(
            doc["model_catalog_json"].as_str(),
            Some(crate::codex_config::CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME)
        );
        // Window-related global keys would override every row, so they are rewritten into the
        // routed provider's own rows.
        assert!(doc.get("model_context_window").is_none(), "{doc:?}");
        assert!(
            doc.get("model_auto_compact_token_limit").is_none(),
            "{doc:?}"
        );

        let catalog = codex_catalog();
        let models = catalog["models"].as_array().unwrap();
        let slugs: Vec<&str> = models.iter().map(|m| m["slug"].as_str().unwrap()).collect();
        assert_eq!(slugs, vec!["gpt-a", "ccs-deepseek/deepseek-v4-pro"]);
        let (route, stacked) = (&models[0], &models[1]);
        assert_eq!(route["priority"], 1);
        assert_eq!(route["context_window"], 200000);
        assert_eq!(route["auto_compact_token_limit"], 150000);
        // The routed provider's rows keep the template value (the template here has none), so
        // adding the first provider doesn't cause sessions on the route to be compacted.
        assert_eq!(route["comp_hash"], Value::Null);
        assert_eq!(stacked["priority"], 2);
        assert_eq!(stacked["display_name"], "DeepSeek V4 Pro（DEEPSEEK）");
        // The "3000" of the DeepSeek official catalog isn't brought over; the window is computed
        // from its own row.
        assert_eq!(stacked["comp_hash"], "cc-switch");
        let window = stacked["context_window"].as_u64().unwrap();
        assert_eq!(
            stacked["auto_compact_token_limit"].as_u64(),
            Some(window * 9 / 10)
        );

        // A row without a configured model catalog publishes only its `model`.
        let views = set_codex_member(&state, "zhipu", true).await;
        assert_eq!(views[2].model_ids, vec!["ccs-zhipu/gpt-zhipu"]);
        let slugs: Vec<String> = codex_catalog()["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["slug"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            slugs,
            vec![
                "gpt-a",
                "ccs-deepseek/deepseek-v4-pro",
                "ccs-zhipu/gpt-zhipu"
            ]
        );

        // Only the default provider left: config.toml and the contract return to how they were
        // without Stack models.
        set_codex_member(&state, "deepseek", false).await;
        set_codex_member(&state, "zhipu", false).await;
        assert_eq!(codex_text(), plain_text);
        assert_eq!(mode(&AppType::Codex).contract.unwrap(), plain_contract);

        exit(&state, &AppType::Codex).await.expect("exit");
        assert!(!state
            .proxy_service
            .live_has_proxy_placeholder(&AppType::Codex));
    }

    /// Subagent model: routing mode writes the routed provider's as usual; Stack mode doesn't
    /// write it (subagents follow the main model) and only deletes these two keys, leaving the
    /// user's own settings in `[agents]`; restored once all Stack models are removed.
    #[tokio::test]
    #[serial]
    async fn codex_stack_mode_leaves_the_subagent_model_to_the_main_model() {
        let _home = Home::new();
        seed_codex("[agents]\nmax_threads = 4\n", None);
        let [_, deepseek, zhipu] = codex_stack_rows();
        let route = codex_native(
            "a",
            "https://a.example/v1",
            "[agents]\ndefault_subagent_model = \"gpt-a-mini\"\ndefault_subagent_reasoning_effort = \"low\"\n",
            None,
        );
        let state = state_with(AppType::Codex, &[route, deepseek, zhipu], "a").await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        let agents = |doc: &toml::Table| {
            let agents = &doc["agents"];
            let text = |key: &str| agents.get(key).and_then(|v| v.as_str()).map(str::to_string);
            (
                text("default_subagent_model"),
                text("default_subagent_reasoning_effort"),
                agents.get("max_threads").and_then(|v| v.as_integer()),
            )
        };
        let routed = (
            Some("gpt-a-mini".to_string()),
            Some("low".to_string()),
            Some(4),
        );
        assert_eq!(agents(&codex_doc()), routed);

        set_codex_member(&state, "deepseek", true).await;
        assert_eq!(agents(&codex_doc()), (None, None, Some(4)));

        set_codex_member(&state, "deepseek", false).await;
        assert_eq!(agents(&codex_doc()), routed);

        exit(&state, &AppType::Codex).await.expect("exit");
        assert_eq!(agents(&codex_doc()), routed);
    }

    fn set_classic_subagents(enabled: bool) {
        crate::settings::update_settings(crate::settings::AppSettings {
            codex_stack_classic_subagents: enabled,
            ..crate::settings::get_settings()
        })
        .unwrap();
    }

    fn catalog_agent_versions() -> Vec<Value> {
        codex_catalog()["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|model| model["multi_agent_version"].clone())
            .collect()
    }

    /// The "经典子 agent" (classic subagents) switch: in Stack mode the merged catalog is rewritten
    /// according to the switch immediately, and turning it off returns to the original catalog;
    /// outside Stack mode nothing is written.
    #[tokio::test]
    #[serial]
    async fn classic_subagents_toggle_rewrites_the_stack_catalog() {
        let _home = Home::new();
        seed_codex("approval_policy = \"on-request\"\n", None);
        let state = state_with(AppType::Codex, &codex_stack_rows(), "a").await;

        // Not in Stack yet: the switch only stores the setting and doesn't touch client files.
        set_classic_subagents(true);
        let before = codex_text();
        resync_codex_stack_catalog(&state).await.expect("no-op");
        assert_eq!(codex_text(), before);
        set_classic_subagents(false);

        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        let native_catalog = codex_catalog();
        let native_contract = mode(&AppType::Codex).contract.unwrap();
        assert!(catalog_agent_versions().iter().all(|v| v != "v1"));

        set_classic_subagents(true);
        resync_codex_stack_catalog(&state).await.expect("classic");
        assert_eq!(catalog_agent_versions(), vec![json!("v1"), json!("v1")]);
        assert_ne!(mode(&AppType::Codex).contract.unwrap(), native_contract);

        // Later additions and removals of Stack models are still written according to the switch.
        set_codex_member(&state, "zhipu", true).await;
        assert_eq!(
            catalog_agent_versions(),
            vec![json!("v1"), json!("v1"), json!("v1")]
        );
        set_codex_member(&state, "zhipu", false).await;

        set_classic_subagents(false);
        resync_codex_stack_catalog(&state).await.expect("native");
        assert_eq!(codex_catalog(), native_catalog);
        assert_eq!(mode(&AppType::Codex).contract.unwrap(), native_contract);

        exit(&state, &AppType::Codex).await.expect("exit");
    }

    /// The routed provider manages its own model catalog file: Stack models can't be published;
    /// the member list is still saved, and the result carries a notice rather than succeeding
    /// silently.
    #[tokio::test]
    #[serial]
    async fn codex_route_with_its_own_catalog_reports_stack_models_unpublished() {
        let _home = Home::new();
        seed_codex("", None);
        let [_, deepseek, zhipu] = codex_stack_rows();
        let route = codex_native(
            "a",
            "https://a.example/v1",
            "model_catalog_json = \"/opt/team/models.json\"\n",
            None,
        );
        let state = state_with(AppType::Codex, &[route, deepseek, zhipu], "a").await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        let plain_text = codex_text();

        let notice = set_stack_member(&state, &AppType::Codex, "deepseek", true)
            .await
            .expect("stack");
        assert_eq!(notice, Some("routeOwnsCatalog"));
        assert!(stack_state_of(&AppType::Codex).is_member("deepseek"));
        assert_eq!(codex_text(), plain_text, "nothing to publish");
        assert_eq!(
            stack_views(&state, &AppType::Codex).unwrap().notice,
            Some("routeOwnsCatalog")
        );

        // No more notice after the member list is emptied.
        let notice = set_stack_member(&state, &AppType::Codex, "deepseek", false)
            .await
            .expect("detach");
        assert_eq!(notice, None);
    }

    /// Fake process table and clock (see `codex_client_catalog::Env`), switched back to the real
    /// ones at the end.
    struct FakeClients {
        now_ms: Arc<std::sync::atomic::AtomicU64>,
        table: Arc<std::sync::Mutex<String>>,
    }

    impl FakeClients {
        const START_MS: u64 = 1_800_000_000_000;

        fn install() -> Self {
            let now_ms = Arc::new(std::sync::atomic::AtomicU64::new(Self::START_MS));
            let table = Arc::new(std::sync::Mutex::new(String::new()));
            let (clock, rows) = (now_ms.clone(), table.clone());
            codex_client_catalog::set_test_env(codex_client_catalog::Env {
                process_table: Box::new(move || Some(rows.lock().unwrap().clone())),
                daemon_started: Box::new(|| None),
                now_ms: Box::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)),
                restart: Box::new(|_| Err("not in tests".to_string())),
            });
            Self { now_ms, table }
        }

        /// The desktop app's app-server, which has been running for `etime` (in `ps` format).
        fn desktop_running_for(&self, etime: &str) {
            *self.table.lock().unwrap() = format!(
                "62347 {etime} /Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex -c features.code_mode_host=true app-server"
            );
        }

        fn advance(&self, ms: u64) {
            self.now_ms
                .fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Drop for FakeClients {
        fn drop(&mut self) {
            codex_client_catalog::reset_test_env();
        }
    }

    async fn stale_clients_of(state: &AppState) -> Option<codex_client_catalog::StaleClients> {
        stack_view_with_clients(state, &AppType::Codex)
            .await
            .expect("stack view")
            .stale_clients
    }

    /// Switching accounts in direct mode also warns that an old login may be cached, without
    /// requiring a model catalog to be generated.
    #[tokio::test]
    #[serial]
    async fn codex_direct_account_switch_reports_the_cached_login() {
        let _home = Home::new();
        let clients = FakeClients::install();
        seed_codex("", Some(&chatgpt_login("acct-a")));
        let official = |id: &str| {
            let mut row = Provider::with_id(
                id.to_string(),
                id.to_uppercase(),
                json!({ "auth": chatgpt_login(id), "config": "" }),
                None,
            );
            row.category = Some("official".to_string());
            row
        };
        let state = state_with(
            AppType::Codex,
            &[official("acct-a"), official("acct-b")],
            "acct-a",
        )
        .await;
        ProviderService::switch(&state, AppType::Codex, "acct-a").unwrap();
        clients.advance(10_000);
        clients.desktop_running_for("00:05");
        assert_eq!(stale_clients_of(&state).await, None);
        clients.advance(10_000);
        ProviderService::switch(&state, AppType::Codex, "acct-b").unwrap();
        clients.desktop_running_for("00:15");
        assert_eq!(codex_login_on_disk()["tokens"]["account_id"], "acct-b");
        assert!(stale_clients_of(&state).await.is_some());
        clients.advance(10_000);
        clients.desktop_running_for("00:05");
        assert_eq!(stale_clients_of(&state).await, None);
    }

    /// The desktop app started before the catalog changed: the Stack view carries `staleClients`;
    /// ones started afterwards don't count as stale.
    #[tokio::test]
    #[serial]
    async fn codex_stack_view_reports_clients_on_an_old_catalog() {
        let _home = Home::new();
        let clients = FakeClients::install();
        seed_codex("", None);
        clients.desktop_running_for("10:00");
        let state = state_with(AppType::Codex, &codex_stack_rows(), "a").await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        assert_eq!(
            stale_clients_of(&state).await,
            Some(codex_client_catalog::StaleClients {
                daemon: false,
                others: true,
                auth: false,
                unverified: false
            })
        );
        // The plain Stack view doesn't read the process table.
        assert_eq!(
            stack_views(&state, &AppType::Codex).unwrap().stale_clients,
            None
        );

        // Started after the desktop app was reopened: what it read is exactly the current
        // catalog.
        clients.advance(10_000);
        clients.desktop_running_for("00:05");
        assert_eq!(stale_clients_of(&state).await, None);

        // The catalog changed again (one more provider added): the desktop app from just now is
        // stale again.
        clients.advance(10_000);
        set_codex_member(&state, "zhipu", true).await;
        clients.desktop_running_for("00:15");
        assert!(stale_clients_of(&state).await.is_some());

        // Switched to routing mode where the routed provider has no model catalog: the pointer is
        // removed while the desktop app still holds the Stack catalog, so it is still reported.
        clients.advance(10_000);
        enter(&state, &AppType::Codex, false)
            .await
            .expect("routing");
        assert_eq!(codex_doc().get("model_catalog_json"), None);
        assert!(stale_clients_of(&state).await.is_some());
        // Started after reopening: it reads the built-in list, which matches the current one.
        clients.advance(10_000);
        clients.desktop_running_for("00:05");
        assert_eq!(stale_clients_of(&state).await, None);
    }

    /// Falling back from routing with a catalog to direct without one: clients started while
    /// routing still hold the routed provider's catalog, so report it; direct users who never went
    /// through the proxy (never had a catalog) are not reported.
    #[tokio::test]
    #[serial]
    async fn codex_leaving_route_reports_clients_still_on_the_route_catalog() {
        let _home = Home::new();
        let clients = FakeClients::install();
        seed_codex("", None);
        let route = codex_native(
            "b",
            "https://b.example/v1",
            "",
            Some(json!({ "models": [{ "model": "b-main", "displayName": "B Main" }] })),
        );
        let state = state_with(
            AppType::Codex,
            &[codex_native("a", "https://a.example/v1", "", None), route],
            "a",
        )
        .await;
        // Always direct with no catalog: clients that have long been running are not reported.
        clients.desktop_running_for("10:00");
        assert_eq!(stale_clients_of(&state).await, None);

        enter_with_route(&state, &AppType::Codex, false, Some("b"))
            .await
            .expect("routing");
        clients.advance(10_000);
        clients.desktop_running_for("00:05");
        assert_eq!(stale_clients_of(&state).await, None);

        clients.advance(10_000);
        exit(&state, &AppType::Codex).await.expect("exit");
        assert_eq!(codex_doc().get("model_catalog_json"), None);
        assert_eq!(
            stale_clients_of(&state).await,
            Some(codex_client_catalog::StaleClients {
                daemon: false,
                others: true,
                auth: false,
                unverified: false
            })
        );

        clients.advance(10_000);
        clients.desktop_running_for("00:05");
        assert_eq!(stale_clients_of(&state).await, None);
    }

    /// After switching from direct to routing mode a model catalog was written, while a client
    /// started in direct mode still holds the old config: the view in routing mode (not
    /// aggregation) must also report `staleClients`; after the client is reopened and reads the
    /// current one, it is no longer reported.
    #[tokio::test]
    #[serial]
    async fn codex_route_view_reports_clients_stale_after_a_mode_switch() {
        let _home = Home::new();
        let clients = FakeClients::install();
        seed_codex("", None);
        let route = codex_native(
            "b",
            "https://b.example/v1",
            "",
            Some(json!({ "models": [{ "model": "b-main", "displayName": "B Main" }] })),
        );
        let state = state_with(
            AppType::Codex,
            &[codex_native("a", "https://a.example/v1", "", None), route],
            "a",
        )
        .await;
        // The client was started in direct mode (when there was no catalog pointer).
        clients.desktop_running_for("10:00");
        assert_eq!(stale_clients_of(&state).await, None);

        enter_with_route(&state, &AppType::Codex, false, Some("b"))
            .await
            .expect("routing");
        assert_eq!(
            codex_doc()["model_catalog_json"].as_str(),
            Some(crate::codex_config::CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME)
        );
        assert_eq!(
            stale_clients_of(&state).await,
            Some(codex_client_catalog::StaleClients {
                daemon: false,
                others: true,
                auth: false,
                unverified: false
            })
        );

        // Started after the client was reopened: what it read is exactly the current catalog.
        clients.advance(10_000);
        clients.desktop_running_for("00:05");
        assert_eq!(stale_clients_of(&state).await, None);
    }

    /// When the routed provider manages its own model catalog (the row's pointer points
    /// elsewhere), the routing mode view doesn't check either: MultiClaude's catalog isn't in use,
    /// and a restart won't make it visible.
    #[tokio::test]
    #[serial]
    async fn codex_route_mode_with_its_own_catalog_does_not_report_clients() {
        let _home = Home::new();
        let clients = FakeClients::install();
        seed_codex("", None);
        clients.desktop_running_for("10:00");
        let route = codex_native(
            "a",
            "https://a.example/v1",
            "model_catalog_json = \"/opt/team/models.json\"\n",
            None,
        );
        let state = state_with(AppType::Codex, &[route], "a").await;
        enter(&state, &AppType::Codex, false)
            .await
            .expect("routing");
        assert_eq!(
            codex_doc()["model_catalog_json"].as_str(),
            Some("/opt/team/models.json")
        );
        assert_eq!(stale_clients_of(&state).await, None);
    }

    #[tokio::test]
    #[serial]
    async fn codex_route_with_its_own_catalog_skips_the_client_check() {
        let _home = Home::new();
        let clients = FakeClients::install();
        seed_codex("", None);
        clients.desktop_running_for("10:00");
        let [_, deepseek, zhipu] = codex_stack_rows();
        let route = codex_native(
            "a",
            "https://a.example/v1",
            "model_catalog_json = \"/opt/team/models.json\"\n",
            None,
        );
        let state = state_with(AppType::Codex, &[route, deepseek, zhipu], "a").await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        let view = stack_view_with_clients(&state, &AppType::Codex)
            .await
            .unwrap();
        assert_eq!(view.notice, Some("routeOwnsCatalog"));
        assert_eq!(view.stale_clients, None);
    }

    /// A model catalog the user specified directly in config.toml: it is kept on write, the
    /// generated catalog has no effect, and a notice is likewise needed. A pointer hand-written
    /// into config.toml can't block aggregation: it is cleared as a key field on entering the
    /// proxy, and the merged catalog is put in after adding to the Stack.
    #[tokio::test]
    #[serial]
    async fn codex_a_hand_written_catalog_pointer_gives_way_to_the_stack_catalog() {
        let _home = Home::new();
        seed_codex("model_catalog_json = \"/work/global-models.json\"\n", None);
        let state = state_with(AppType::Codex, &codex_stack_rows(), "a").await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        assert!(
            codex_doc().get("model_catalog_json").is_none(),
            "{}",
            codex_text()
        );

        let notice = set_stack_member(&state, &AppType::Codex, "deepseek", true)
            .await
            .expect("stack");
        assert_eq!(notice, None);
        assert_eq!(
            codex_doc()["model_catalog_json"].as_str(),
            Some(crate::codex_config::CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME)
        );
    }

    /// "改用 MultiClaude 的模型目录" (use MultiClaude's model catalog) on the notice: remove the pointer
    /// in the routed provider's row, delete along with it the copy the contract brought into live,
    /// put in the merged catalog, and stop showing the notice. The rest of the row stays as is.
    #[tokio::test]
    #[serial]
    async fn codex_adopting_the_catalog_drops_the_route_rows_own_pointer() {
        let _home = Home::new();
        seed_codex("", None);
        let [_, deepseek, zhipu] = codex_stack_rows();
        let route = codex_native(
            "a",
            "https://a.example/v1",
            "model_catalog_json = \"/opt/team/models.json\"\nmodel_verbosity = \"high\"\n",
            None,
        );
        let state = state_with(AppType::Codex, &[route, deepseek, zhipu], "a").await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        assert_eq!(
            codex_doc()["model_catalog_json"].as_str(),
            Some("/opt/team/models.json")
        );

        let notice = adopt_codex_stack_catalog(&state).await.expect("adopt");
        assert_eq!(notice, None);
        let row = state.db.get_provider_by_id("a", "codex").unwrap().unwrap();
        let row_config = row.settings_config["config"].as_str().unwrap();
        assert!(
            !row_config.contains("model_catalog_json") && row_config.contains("model_verbosity"),
            "{row_config}"
        );
        assert_eq!(
            codex_doc()["model_catalog_json"].as_str(),
            Some(crate::codex_config::CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME)
        );
        let slugs: Vec<String> = codex_catalog()["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["slug"].as_str().unwrap().to_string())
            .collect();
        assert!(
            slugs.contains(&"ccs-deepseek/deepseek-v4-pro".to_string()),
            "{slugs:?}"
        );
        assert_eq!(stack_views(&state, &AppType::Codex).unwrap().notice, None);
    }

    /// The model catalog pointer in the editor belongs to this card: a hand-written one in live is
    /// neither shown nor pulled into the row, and is cleared when saving the current card; a
    /// foreign pointer the user writes in the editor is stored in the row and written with the
    /// card; a pointer to MultiClaude's catalog isn't stored (the writer decides it).
    #[tokio::test]
    #[serial]
    async fn codex_editor_catalog_pointer_belongs_to_the_card() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(
            &format!("model_catalog_json = \"/work/mine.json\"\n{CODEX_USER_LIVE}"),
            None,
        );
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;
        let open = |id: &str| {
            let row = state.db.get_provider_by_id(id, "codex").unwrap().unwrap();
            let view =
                ProviderService::editor_view(&state, AppType::Codex, &row.settings_config, None)
                    .expect("view");
            (row, view.settings)
        };
        let save = |mut row: Provider, edited: Value, base: Value| {
            row.settings_config = edited;
            ProviderService::update_from_editor(
                &state,
                AppType::Codex,
                None,
                row,
                Some(crate::services::provider::EditorSave {
                    base,
                    draft: None,
                    on_conflict: Default::default(),
                }),
            )
        };
        let row_config = |id: &str| {
            state
                .db
                .get_provider_by_id(id, "codex")
                .unwrap()
                .unwrap()
                .settings_config["config"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let with_pointer = |base: &Value, pointer: &str| {
            let mut edited = base.clone();
            edited["config"] = json!(format!(
                "model_catalog_json = {pointer:?}\n{}",
                base["config"].as_str().unwrap()
            ));
            edited
        };
        let pointer = || {
            codex_doc()
                .get("model_catalog_json")
                .and_then(|value| value.as_str().map(str::to_string))
        };

        let (row, base) = open("a");
        assert!(
            !base["config"]
                .as_str()
                .unwrap()
                .contains("model_catalog_json"),
            "{base}"
        );
        save(row, base.clone(), base).expect("save as is");
        assert!(!row_config("a").contains("model_catalog_json"));
        assert_eq!(pointer(), None, "{}", codex_text());

        // Hand-writing MultiClaude's own catalog: a has no model mapping, so no catalog is
        // generated, it isn't stored in the row and isn't written into live either.
        let ours = crate::codex_config::get_codex_model_catalog_path()
            .display()
            .to_string();
        let (row, base) = open("a");
        save(row, with_pointer(&base, &ours), base).expect("save ours");
        assert!(!row_config("a").contains("model_catalog_json"));
        assert_eq!(pointer(), None, "{}", codex_text());

        let (row, base) = open("b");
        save(row, with_pointer(&base, "/work/b.json"), base).expect("save b pointer");
        assert!(
            row_config("b").contains("model_catalog_json = \"/work/b.json\""),
            "{}",
            row_config("b")
        );
        ProviderService::switch(&state, AppType::Codex, "b").expect("to b");
        assert_eq!(pointer().as_deref(), Some("/work/b.json"));
        ProviderService::switch(&state, AppType::Codex, "a").expect("to a");
        assert_eq!(pointer(), None, "{}", codex_text());
    }

    /// The plain save entry point (without the editor base) changed the model catalog of a
    /// provider in the Stack: the merged catalog is recomputed accordingly.
    #[tokio::test]
    #[serial]
    async fn editing_an_stacked_codex_provider_rewrites_the_catalog() {
        let _home = Home::new();
        seed_codex("", None);
        let state = state_with(AppType::Codex, &codex_stack_rows(), "a").await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;

        let mut deepseek = state
            .db
            .get_provider_by_id("deepseek", "codex")
            .unwrap()
            .unwrap();
        deepseek.settings_config["modelCatalog"] = json!({ "models": [
            { "model": "deepseek-v5" }
        ]});
        ProviderService::update(&state, AppType::Codex, None, deepseek).expect("update deepseek");
        let slugs: Vec<String> = codex_catalog()["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["slug"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(slugs, vec!["gpt-a", "ccs-deepseek/deepseek-v5"]);
    }

    #[tokio::test]
    #[serial]
    async fn codex_a_broken_stacked_provider_is_skipped_and_cannot_be_stacked() {
        let _home = Home::new();
        seed_codex("", None);
        let mut rows = codex_stack_rows().to_vec();
        let mut broken = codex_native("broken", "https://b.example/v1", "", None);
        broken.settings_config["config"] = json!("model = [\n");
        rows.push(broken);
        let state = state_with(AppType::Codex, &rows, "a").await;
        enter(&state, &AppType::Codex, true).await.expect("enter");

        // A row whose config can't be parsed can't be added to the Stack, and nothing changes.
        let error = set_stack_member(&state, &AppType::Codex, "broken", true)
            .await
            .unwrap_err();
        assert!(!error.partial);
        assert_eq!(stack_state_of(&AppType::Codex).members, vec!["a"]);

        // It broke only after being added to the Stack (for example cloud sync replaced the row):
        // only that provider is skipped, the others are published as usual, and rewrites and
        // route changes are unaffected.
        set_codex_member(&state, "deepseek", true).await;
        set_codex_member(&state, "zhipu", true).await;
        assert_eq!(
            catalog_slugs(),
            vec![
                "gpt-a",
                "ccs-deepseek/deepseek-v4-pro",
                "ccs-zhipu/gpt-zhipu"
            ]
        );
        let mut zhipu = state
            .db
            .get_provider_by_id("zhipu", "codex")
            .unwrap()
            .unwrap();
        zhipu.settings_config["config"] = json!("model = [\n");
        state.db.save_provider("codex", &zhipu).unwrap();
        resync_route(&state, &AppType::Codex).await.expect("resync");
        assert_eq!(
            catalog_slugs(),
            vec!["gpt-a", "ccs-deepseek/deepseek-v4-pro"]
        );
        switch_route(&state, &AppType::Codex, "deepseek")
            .await
            .expect("switch route");
        assert_eq!(
            mode(&AppType::Codex).proxy_route.as_deref(),
            Some("deepseek")
        );
    }

    /// The TOML in the row is broken on the key line: the parse diagnostic includes that line
    /// verbatim, so the failure log must not write it into the log file.
    #[tokio::test]
    #[serial]
    async fn failure_logs_drop_the_config_line_a_broken_row_quotes() {
        let _home = Home::new();
        seed_codex("", None);
        let secret = "sk-review-only-secret";
        let mut rows = codex_stack_rows().to_vec();
        let mut broken = codex_native("broken", "https://b.example/v1", "", None);
        broken.settings_config["config"] =
            json!(format!("experimental_bearer_token = \"{secret}\" !\n"));
        rows.push(broken);
        let state = state_with(AppType::Codex, &rows, "a").await;

        let switch_error = ProviderService::switch(&state, AppType::Codex, "broken")
            .unwrap_err()
            .to_string();
        let enter_error = enter_with_route(&state, &AppType::Codex, false, Some("broken"))
            .await
            .unwrap_err();
        for error in [switch_error, enter_error] {
            assert!(error.contains(secret), "前提：错误里带配置原文 {error}");
            let logged = crate::error_for_log(&error);
            assert!(!logged.contains(secret), "{logged}");
            assert!(logged.contains("line 1"), "{logged}");
        }
    }

    #[tokio::test]
    #[serial]
    async fn codex_official_accounts_cannot_be_stacked() {
        let _home = Home::new();
        seed_codex("", None);
        let mut rows = codex_stack_rows().to_vec();
        rows.push(codex_official());
        let state = state_with(AppType::Codex, &rows, "a").await;
        let error = set_stack_member(
            &state,
            &AppType::Codex,
            crate::database::CODEX_OFFICIAL_PROVIDER_ID,
            true,
        )
        .await
        .expect_err("official");
        assert!(!error.partial);
        assert!(stack_state_of(&AppType::Codex).members.is_empty());
    }

    fn stack_state_of(app: &AppType) -> StackState {
        state::stack(&DeviceStore::for_device(), app.as_str()).unwrap()
    }

    // ---- Stack models: Codex official as route ----

    use crate::services::provider::codex_official_models::testing::{
        login as chatgpt, native_models, Calls, Fake,
    };
    use crate::services::provider::codex_official_models::{self as official_models, Fetch};
    use crate::services::subscription::CodexKeychainLogin;

    /// Swap in a fake official endpoint; swapped back at the end.
    struct FakeModels {
        calls: Calls,
        now: Arc<std::sync::Mutex<u64>>,
        responses: Arc<std::sync::Mutex<Vec<Fetch>>>,
        keychain_reads: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Drop for FakeModels {
        fn drop(&mut self) {
            official_models::reset_test_env();
        }
    }

    const NOW: u64 = 1_800_000_000;

    fn fake_models(
        responses: Vec<Fetch>,
        keychain: CodexKeychainLogin,
        on_fetch: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> FakeModels {
        fake_models_sharing(
            responses,
            Arc::new(std::sync::Mutex::new(keychain)),
            on_fetch,
        )
    }

    /// Same as [`fake_models`], with the keychain held by the caller so it can be replaced during
    /// a fetch.
    fn fake_models_sharing(
        responses: Vec<Fetch>,
        keychain: Arc<std::sync::Mutex<CodexKeychainLogin>>,
        on_fetch: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> FakeModels {
        let calls: Calls = Arc::default();
        let now = Arc::new(std::sync::Mutex::new(NOW));
        let responses = Arc::new(std::sync::Mutex::new(responses));
        let keychain_reads: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
        Fake {
            version: Some("0.158.0".to_string()),
            responses: responses.clone(),
            bundled: None,
            keychain,
            keychain_reads: keychain_reads.clone(),
            now: now.clone(),
            calls: calls.clone(),
            on_fetch,
        }
        .install();
        FakeModels {
            calls,
            now,
            responses,
            keychain_reads,
        }
    }

    fn official_list(extra: &[(&str, i64)]) -> Fetch {
        let mut slugs = vec![("gpt-6-sol", 4), ("gpt-5.5", 12)];
        slugs.extend_from_slice(extra);
        Fetch::Models {
            models: native_models(&slugs),
            etag: Some("\"e1\"".to_string()),
        }
    }

    fn catalog_slugs() -> Vec<String> {
        codex_catalog()["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["slug"].as_str().unwrap().to_string())
            .collect()
    }

    fn codex_official_stack_rows() -> Vec<Provider> {
        let mut rows = vec![codex_official()];
        rows.extend(codex_stack_rows());
        rows
    }

    /// The keychain couldn't be read at the moment the catalog was written, so the aggregated
    /// models are temporarily unavailable; when the keychain becomes readable again the cached
    /// entry is still fresh, and the background check rewrites directly from it without going
    /// online (not waiting for the entry to pass its freshness period).
    #[tokio::test]
    #[serial]
    async fn codex_a_fallback_recovers_from_a_fresh_entry_once_the_login_is_back() {
        let _home = Home::new();
        seed_codex(
            "cli_auth_credentials_store = \"auto\"\n",
            Some(&chatgpt("ws", "alice")),
        );
        let keychain = Arc::new(std::sync::Mutex::new(CodexKeychainLogin::Missing));
        let fake = fake_models_sharing(vec![official_list(&[])], keychain.clone(), None);
        let official = crate::database::CODEX_OFFICIAL_PROVIDER_ID;
        let state = state_with(AppType::Codex, &codex_official_stack_rows(), official).await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        assert!(catalog_slugs().contains(&"gpt-6-sol".to_string()));

        *keychain.lock().unwrap() = CodexKeychainLogin::Unknown;
        resync_route(&state, &AppType::Codex).await.expect("resync");
        let view = stack_views(&state, &AppType::Codex).unwrap();
        assert_eq!(view.notice, Some("officialModelsUnavailable"));
        assert_eq!(view.notice_reasons, vec!["noLogin", "noCli"]);

        *keychain.lock().unwrap() = CodexKeychainLogin::Missing;
        *fake.now.lock().unwrap() = NOW + 3600;
        check_codex_official_models(&state).await;
        assert_eq!(fake.calls.lock().unwrap().len(), 1, "no new fetch");
        assert!(catalog_slugs().contains(&"gpt-6-sol".to_string()));
        assert!(stack_views(&state, &AppType::Codex)
            .unwrap()
            .notice
            .is_none());
    }

    #[tokio::test]
    #[serial]
    async fn codex_official_route_lists_every_official_model_before_the_stacked_ones() {
        let _home = Home::new();
        let alice = chatgpt("ws", "alice");
        seed_codex("", Some(&alice));
        let auth_bytes = fs::read(codex_auth_path()).unwrap();
        let fake = fake_models(vec![official_list(&[])], CodexKeychainLogin::Missing, None);
        let official = crate::database::CODEX_OFFICIAL_PROVIDER_ID;
        let state = state_with(AppType::Codex, &codex_official_stack_rows(), official).await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        assert!(
            fake.calls.lock().unwrap().is_empty(),
            "no stacked models, no fetch"
        );

        set_codex_member(&state, "deepseek", true).await;
        assert_eq!(
            catalog_slugs(),
            vec!["gpt-6-sol", "gpt-5.5", "ccs-deepseek/deepseek-v4-pro"]
        );
        let catalog = codex_catalog();
        let sol = &catalog["models"][0];
        // Native fields are kept, and the old instructions field is added.
        assert_eq!(sol["comp_hash"], "3000");
        assert_eq!(sol["base_instructions"], "T");
        // The list is fetched with the login Codex will actually use; auth.json is never written
        // during the whole process.
        assert_eq!(
            fake.calls.lock().unwrap().clone(),
            vec![("ws|sub:alice".to_string(), "0.158.0".to_string(), None)]
        );
        assert_eq!(fs::read(codex_auth_path()).unwrap(), auth_bytes);
        assert!(stack_views(&state, &AppType::Codex)
            .unwrap()
            .notice
            .is_none());

        // Background check: after one hour it is still fresh and doesn't go online; after seven
        // hours it refreshes, and rewrites the catalog if the list changed.
        *fake.now.lock().unwrap() = NOW + 3600;
        check_codex_official_models(&state).await;
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
        *fake.now.lock().unwrap() = NOW + 7 * 3600;
        fake.responses
            .lock()
            .unwrap()
            .push(official_list(&[("gpt-6-luna", 5)]));
        check_codex_official_models(&state).await;
        assert_eq!(
            fake.calls.lock().unwrap().last().unwrap().2.as_deref(),
            Some("\"e1\""),
            "the refresh revalidates with the etag"
        );
        assert!(catalog_slugs().contains(&"gpt-6-luna".to_string()));

        // Member list emptied: the catalog is no longer written.
        set_codex_member(&state, "deepseek", false).await;
        assert!(codex_doc().get("model_catalog_json").is_none());
        exit(&state, &AppType::Codex).await.expect("exit");
        assert_eq!(fs::read(codex_auth_path()).unwrap(), auth_bytes);
    }

    /// #8014: when the local Codex is too old the server returns only hidden entries. Writing them
    /// as is would leave no official model visible in the picker, only Stack models; don't write
    /// such a catalog, and prompt to upgrade.
    #[tokio::test]
    #[serial]
    async fn codex_official_list_without_a_listed_model_is_not_published() {
        let _home = Home::new();
        seed_codex("", Some(&chatgpt("ws", "alice")));
        let mut models = native_models(&[("gpt-5.5", 1), ("codex-auto-review", 2)]);
        for model in &mut models {
            model["visibility"] = serde_json::json!("hide");
        }
        let _fake = fake_models(
            vec![Fetch::Models { models, etag: None }],
            CodexKeychainLogin::Missing,
            None,
        );
        let official = crate::database::CODEX_OFFICIAL_PROVIDER_ID;
        let state = state_with(AppType::Codex, &codex_official_stack_rows(), official).await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        assert!(codex_doc().get("model_catalog_json").is_none());
        assert_eq!(
            stack_views(&state, &AppType::Codex).unwrap().notice,
            Some("officialModelsOutdated")
        );
    }

    /// The list changed but the rewrite failed (here config.toml happens to be unparseable): the
    /// cache is already new, so the next check doesn't go online again and won't get "list
    /// changed" either, yet it still writes the client files from the cache.
    #[tokio::test]
    #[serial]
    async fn codex_a_failed_rewrite_after_a_refresh_is_retried_at_the_next_check() {
        let _home = Home::new();
        seed_codex("", Some(&chatgpt("ws", "alice")));
        let fetches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let break_config: Box<dyn Fn() + Send + Sync> = {
            let fetches = fetches.clone();
            Box::new(move || {
                // config.toml happened to be broken during the second fetch (background refresh).
                if fetches.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                    fs::write(codex_config_path(), "model = [\n").unwrap();
                }
            })
        };
        let fake = fake_models(
            vec![official_list(&[]), official_list(&[("gpt-6-luna", 5)])],
            CodexKeychainLogin::Missing,
            Some(break_config),
        );
        let official = crate::database::CODEX_OFFICIAL_PROVIDER_ID;
        let state = state_with(AppType::Codex, &codex_official_stack_rows(), official).await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        let good = codex_text();

        *fake.now.lock().unwrap() = NOW + 7 * 3600;
        check_codex_official_models(&state).await;
        assert_eq!(fake.calls.lock().unwrap().len(), 2);
        assert!(!catalog_slugs().contains(&"gpt-6-luna".to_string()));

        fs::write(codex_config_path(), &good).unwrap();
        check_codex_official_models(&state).await;
        assert_eq!(fake.calls.lock().unwrap().len(), 2, "the cache is fresh");
        assert!(catalog_slugs().contains(&"gpt-6-luna".to_string()));

        // The flag is cleared after the catch-up write succeeds: checking again does nothing.
        let written = codex_text();
        check_codex_official_models(&state).await;
        assert_eq!(codex_text(), written);
    }

    #[tokio::test]
    #[serial]
    async fn codex_a_login_that_changes_before_the_write_stops_it() {
        let _home = Home::new();
        seed_codex("", Some(&chatgpt("ws", "alice")));
        // The list was fetched as alice before taking the lock, then Codex happened to switch to
        // bob's login in the same workspace.
        let _fake = fake_models(
            vec![official_list(&[])],
            CodexKeychainLogin::Missing,
            Some(Box::new(|| {
                fs::write(codex_auth_path(), chatgpt("ws", "bob").to_string()).unwrap();
            })),
        );
        let official = crate::database::CODEX_OFFICIAL_PROVIDER_ID;
        let state = state_with(AppType::Codex, &codex_official_stack_rows(), official).await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        let before = codex_text();

        let error = set_stack_member(&state, &AppType::Codex, "deepseek", true)
            .await
            .expect_err("login changed");
        assert!(!error.partial, "{}", error.message);
        assert_eq!(codex_text(), before);
        assert!(!crate::codex_config::get_codex_model_catalog_path().exists());
        assert!(stack_state_of(&AppType::Codex).members.is_empty());
    }

    /// The keychain isn't governed by the write lock: while the list was being fetched as alice,
    /// Codex switched to bob in the keychain, so alice's list must not be written for bob.
    #[tokio::test]
    #[serial]
    async fn codex_a_keychain_login_that_changes_during_the_fetch_stops_the_write() {
        let _home = Home::new();
        seed_codex("cli_auth_credentials_store = \"keyring\"\n", None);
        let keychain = Arc::new(std::sync::Mutex::new(CodexKeychainLogin::Found(chatgpt(
            "ws", "alice",
        ))));
        let switched = keychain.clone();
        let fake = fake_models_sharing(
            vec![official_list(&[])],
            keychain,
            Some(Box::new(move || {
                *switched.lock().unwrap() = CodexKeychainLogin::Found(chatgpt("ws", "bob"));
            })),
        );
        let official = crate::database::CODEX_OFFICIAL_PROVIDER_ID;
        let state = state_with(AppType::Codex, &codex_official_stack_rows(), official).await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        let before = codex_text();

        let error = set_stack_member(&state, &AppType::Codex, "deepseek", true)
            .await
            .expect_err("login changed");
        assert!(!error.partial, "{}", error.message);
        assert_eq!(fake.calls.lock().unwrap()[0].0, "ws|sub:alice");
        assert_eq!(codex_text(), before);
        assert!(!crate::codex_config::get_codex_model_catalog_path().exists());
        assert!(stack_state_of(&AppType::Codex).members.is_empty());

        // Retry by fetching again as bob.
        *fake.responses.lock().unwrap() = vec![official_list(&[])];
        set_codex_member(&state, "deepseek", true).await;
        assert_eq!(fake.calls.lock().unwrap()[1].0, "ws|sub:bob");
        assert!(catalog_slugs().contains(&"gpt-6-sol".to_string()));
    }

    #[tokio::test]
    #[serial]
    async fn codex_the_login_comes_from_where_codex_keeps_it() {
        let _home = Home::new();
        let official = crate::database::CODEX_OFFICIAL_PROVIDER_ID;

        // keyring: auth.json still holds alice, but Codex uses bob from the keychain.
        seed_codex(
            "cli_auth_credentials_store = \"keyring\"\n",
            Some(&chatgpt("ws", "alice")),
        );
        let fake = fake_models(
            vec![official_list(&[])],
            CodexKeychainLogin::Found(chatgpt("ws", "bob")),
            None,
        );
        let state = state_with(AppType::Codex, &codex_official_stack_rows(), official).await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        assert_eq!(fake.calls.lock().unwrap()[0].0, "ws|sub:bob");
        // Predicting the login reads once, and it is read once more after fetching the list for
        // the check after taking the lock; it isn't read inside the write lock.
        assert_eq!(
            fake.keychain_reads
                .load(std::sync::atomic::Ordering::SeqCst),
            2
        );
        exit(&state, &AppType::Codex).await.expect("exit");
        set_codex_member(&state, "deepseek", false).await;
        drop(fake);

        // auto: when the keychain can't be read (Windows, Linux, or access denied) it is unknown
        // who Codex uses, so don't substitute alice from auth.json.
        seed_codex(
            "cli_auth_credentials_store = \"auto\"\n",
            Some(&chatgpt("ws", "alice")),
        );
        let fake = fake_models(vec![official_list(&[])], CodexKeychainLogin::Unknown, None);
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        assert!(fake.calls.lock().unwrap().is_empty());
        let view = stack_views(&state, &AppType::Codex).unwrap();
        assert_eq!(view.notice, Some("officialModelsUnavailable"));
        assert_eq!(view.notice_reasons, vec!["noLogin", "noCli"]);
        exit(&state, &AppType::Codex).await.expect("exit");
        set_codex_member(&state, "deepseek", false).await;
        drop(fake);

        // auto: the keychain definitely has nothing, so Codex falls back to auth.json.
        seed_codex(
            "cli_auth_credentials_store = \"auto\"\n",
            Some(&chatgpt("ws", "alice")),
        );
        let fake = fake_models(vec![official_list(&[])], CodexKeychainLogin::Missing, None);
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        assert_eq!(fake.calls.lock().unwrap()[0].0, "ws|sub:alice");
        exit(&state, &AppType::Codex).await.expect("exit");
        set_codex_member(&state, "deepseek", false).await;
        drop(fake);

        // ephemeral: the login is never written to disk, so don't fetch; without a bundled list
        // the Stack models are temporarily unavailable and no catalog is written.
        seed_codex(
            "cli_auth_credentials_store = \"ephemeral\"\n",
            Some(&chatgpt("ws", "alice")),
        );
        let fake = fake_models(vec![official_list(&[])], CodexKeychainLogin::Missing, None);
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        assert!(fake.calls.lock().unwrap().is_empty());
        assert!(codex_doc().get("model_catalog_json").is_none());
        assert_eq!(
            stack_views(&state, &AppType::Codex).unwrap().notice,
            Some("officialModelsUnavailable")
        );
        exit(&state, &AppType::Codex).await.expect("exit");
        set_codex_member(&state, "deepseek", false).await;
        drop(fake);

        // The login hasn't been refreshed for more than 8 days: don't fetch, and state clearly in
        // the notice that the login has expired rather than a generic "读取不到" (cannot read).
        let mut stale = chatgpt("ws", "alice");
        stale["last_refresh"] = serde_json::json!("2026-01-01T00:00:00Z");
        seed_codex("", Some(&stale));
        let fake = fake_models(vec![official_list(&[])], CodexKeychainLogin::Missing, None);
        enter(&state, &AppType::Codex, true).await.expect("enter");
        set_codex_member(&state, "deepseek", true).await;
        assert!(fake.calls.lock().unwrap().is_empty());
        let view = stack_views(&state, &AppType::Codex).unwrap();
        assert_eq!(view.notice, Some("officialModelsUnavailable"));
        assert_eq!(view.notice_reasons, vec!["loginStale", "noCli"]);
    }

    #[tokio::test]
    #[serial]
    async fn codex_switching_back_to_official_uses_the_login_it_will_restore() {
        let _home = Home::new();
        set_preservation(false);
        seed_codex("", Some(&chatgpt("ws", "alice")));
        let fake = fake_models(vec![official_list(&[])], CodexKeychainLogin::Missing, None);
        let state = state_with(AppType::Codex, &codex_official_stack_rows(), "a").await;
        // Direct switch to a third party: the login goes into the stash and auth.json is deleted.
        ProviderService::switch(&state, AppType::Codex, "a").expect("direct a");
        assert!(!codex_auth_path().exists());
        set_codex_member(&state, "deepseek", true).await;
        enter(&state, &AppType::Codex, true).await.expect("enter");
        assert!(fake.calls.lock().unwrap().is_empty(), "third-party route");

        // Changing route to the official card: auth.json gets alice back from the stash, and the
        // list is fetched as alice.
        let official = crate::database::CODEX_OFFICIAL_PROVIDER_ID;
        ProviderService::switch(&state, AppType::Codex, official).expect("route to official");
        assert_eq!(fake.calls.lock().unwrap()[0].0, "ws|sub:alice");
        assert!(catalog_slugs().contains(&"gpt-6-sol".to_string()));
        let restored: Value = crate::config::read_json_file(&codex_auth_path()).unwrap();
        assert_eq!(restored["tokens"]["account_id"], "ws");
    }

    /// `getCodexCustomTemplate()` of `src/config/codexTemplates.ts`: empty key,
    /// `requires_openai_auth = true`. The add dialog projects it as soon as it opens.
    fn codex_keyless_template() -> Value {
        json!({
            "auth": { "OPENAI_API_KEY": "" },
            "config": "model_provider = \"custom\"\nmodel = \"gpt-5.6-sol\"\n\n[model_providers.custom]\nname = \"custom\"\nwire_api = \"responses\"\nrequires_openai_auth = true\n",
        })
    }

    /// A draft without a key: showing "what it will look like after switching" and saving the row
    /// only are not blocked by the switch safety gate; when it is to go into live (routing to it,
    /// direct switch to it) it is still rejected, otherwise the ChatGPT login would be sent to a
    /// third party.
    #[tokio::test]
    #[serial]
    async fn codex_keyless_draft_is_shown_and_saved_but_never_written_to_live() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex("model = \"gpt-5.4\"\n", Some(&chatgpt_login("acct")));
        let [a, b] = codex_a_b();
        let official = codex_official();
        let state = state_with(AppType::Codex, &[a, b, official.clone()], &official.id).await;
        ProviderService::switch(&state, AppType::Codex, &official.id).expect("official");
        let template = codex_keyless_template();
        let view = |state: &AppState, label: &str| -> Value {
            let view = ProviderService::editor_view(state, AppType::Codex, &template, None)
                .unwrap_or_else(|err| panic!("{label}: cannot show the template: {err}"));
            let shown = view.settings["config"].as_str().unwrap().to_string();
            assert!(!shown.contains("pending-key"), "{label}: {shown}");
            let doc: toml::Table = toml::from_str(&shown).unwrap();
            assert_eq!(
                doc["model_provider"].as_str(),
                Some("custom"),
                "{label}: {shown}"
            );
            assert!(doc.get("openai_base_url").is_none(), "{label}: {shown}");
            let route = &doc["model_providers"]["custom"];
            assert_eq!(
                route["requires_openai_auth"].as_bool(),
                Some(true),
                "{label}: {shown}"
            );
            assert!(
                route.get("experimental_bearer_token").is_none(),
                "{label}: {shown}"
            );
            view.settings
        };

        // Direct (currently the official card).
        view(&state, "direct");
        // The proxy's official route: the top level of live is openai_base_url.
        enter(&state, &AppType::Codex, false).await.expect("enter");
        let routed = codex_text();
        assert!(routed.contains("openai_base_url"), "{routed}");
        let shown = view(&state, "official proxy route");

        // The form confirmed "save without a key": only the row is stored, live is untouched, and
        // the placeholder key doesn't go into the row.
        let draft = Provider::with_id("c".into(), "C".into(), template.clone(), None);
        add_from_editor(&state, AppType::Codex, draft, shown.clone(), shown)
            .expect("a keyless row can be saved");
        assert_eq!(codex_text(), routed);
        let c = state.db.get_provider_by_id("c", "codex").unwrap().unwrap();
        let c_config = c.settings_config["config"].as_str().unwrap();
        assert!(!c_config.contains("pending-key"), "{c_config}");
        assert!(
            !c_config.contains("experimental_bearer_token"),
            "{c_config}"
        );
        assert!(
            c_config.contains("requires_openai_auth = true"),
            "{c_config}"
        );

        // Routing to it and direct switching to it are both rejected, and live is untouched.
        let err = ProviderService::switch(&state, AppType::Codex, "c").expect_err("route to c");
        assert!(err.to_string().contains("requires_openai_auth"), "{err}");
        assert_eq!(codex_text(), routed);
        exit(&state, &AppType::Codex).await.expect("exit");
        let direct_live = codex_text();
        let err = ProviderService::switch(&state, AppType::Codex, "c").expect_err("switch to c");
        assert!(err.to_string().contains("requires_openai_auth"), "{err}");
        assert_eq!(codex_text(), direct_live);
        assert_eq!(
            direct(&state, &AppType::Codex).as_deref(),
            Some(official.id.as_str())
        );
    }

    /// Editing the current provider in direct mode: saving also puts the key fields into live, so
    /// removing the key is still rejected, the row is rolled back and live is untouched.
    #[tokio::test]
    #[serial]
    async fn codex_editing_the_current_provider_into_a_keyless_row_is_refused() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex(CODEX_USER_LIVE, Some(&chatgpt_login("acct")));
        let state = state_with(AppType::Codex, &codex_a_b(), "a").await;
        ProviderService::switch(&state, AppType::Codex, "a").expect("a");
        let before_live = codex_text();
        let mut row = state.db.get_provider_by_id("a", "codex").unwrap().unwrap();
        let before_row = row.settings_config.clone();

        let base = ProviderService::editor_view(&state, AppType::Codex, &row.settings_config, None)
            .expect("view")
            .settings;
        let mut doc: toml_edit::DocumentMut = base["config"].as_str().unwrap().parse().unwrap();
        doc["model_providers"]["custom"]["requires_openai_auth"] = toml_edit::value(true);
        let mut edited = base.clone();
        edited["config"] = json!(doc.to_string());
        edited["auth"]["OPENAI_API_KEY"] = json!("");
        row.settings_config = edited;
        let err = ProviderService::update_from_editor(
            &state,
            AppType::Codex,
            None,
            row,
            Some(crate::services::provider::EditorSave {
                base,
                draft: None,
                on_conflict: Default::default(),
            }),
        )
        .expect_err("the current provider cannot lose its key");
        assert!(err.to_string().contains("requires_openai_auth"), "{err}");
        assert_eq!(codex_text(), before_live);
        assert_eq!(
            state
                .db
                .get_provider_by_id("a", "codex")
                .unwrap()
                .unwrap()
                .settings_config,
            before_row
        );
    }

    /// Adding the first provider also writes it into live: without a key it is still rejected, and
    /// the row isn't kept.
    #[tokio::test]
    #[serial]
    async fn codex_adding_a_keyless_first_provider_is_refused() {
        let _home = Home::new();
        set_preservation(true);
        seed_codex("model = \"gpt-5.4\"\n", Some(&chatgpt_login("acct")));
        let state = state_without_providers().await;
        let before = codex_text();
        let template = codex_keyless_template();
        let base = ProviderService::editor_view(&state, AppType::Codex, &template, None)
            .expect("view")
            .settings;
        let draft = Provider::with_id("c".into(), "C".into(), template, None);
        let err = add_from_editor(&state, AppType::Codex, draft, base.clone(), base)
            .expect_err("a keyless first provider would go live");
        assert!(err.to_string().contains("requires_openai_auth"), "{err}");
        assert!(state.db.get_provider_by_id("c", "codex").unwrap().is_none());
        assert_eq!(codex_text(), before);
    }
}
