//! There are two "current providers": the direct pointer and the proxy route, independent of each
//! other.
//!
//! Always read the current provider through [`provider_for`], stating what it is read for. Reading
//! the direct pointer directly (`settings::get_effective_current_provider`,
//! `Database::get_current_provider`) is only allowed here and where they are defined, enforced by
//! the test below.

use crate::app_config::AppType;
use crate::database::Database;
use crate::error::AppError;
use crate::live::engine::DeviceStore;
use crate::provider::Provider;

use super::state::{self, ModeState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Direct pointer: the provider written into client files in direct mode, and written back
    /// when exiting the proxy in proxy mode.
    Direct,
    /// The provider requests are actually sent to: the proxy route in proxy mode, the direct
    /// pointer in direct mode. "Current" in the UI, usage, speed tests and project snapshots all
    /// go by it.
    InUse,
}

/// This app's mode state; apps that don't support local routing are always direct.
pub fn mode_state(app: &AppType) -> ModeState {
    if !app.supports_local_proxy() {
        return ModeState::default();
    }
    state::mode_state(&DeviceStore::for_device(), app.as_str()).unwrap_or_else(|err| {
        log::warn!("读取 {} 的模式状态失败，按直连处理: {err}", app.as_str());
        ModeState::default()
    })
}

pub fn is_proxy(app: &AppType) -> bool {
    mode_state(app).is_proxy()
}

/// Same as [`is_proxy`], looking at several apps at once while reading the state file only once
/// (the status panel polls every 2 seconds).
pub fn proxy_flags<const N: usize>(apps: [AppType; N]) -> [bool; N] {
    let names = apps.each_ref().map(AppType::as_str);
    match state::mode_states(&DeviceStore::for_device(), names) {
        Ok(states) => {
            std::array::from_fn(|i| apps[i].supports_local_proxy() && states[i].is_proxy())
        }
        Err(err) => {
            log::warn!("读取模式状态失败，按直连处理: {err}");
            [false; N]
        }
    }
}

pub fn provider_for(
    db: &Database,
    app: &AppType,
    purpose: Purpose,
) -> Result<Option<String>, AppError> {
    if purpose == Purpose::InUse {
        if let Some(route) = proxy_route_row(db, app)? {
            return Ok(Some(route.id));
        }
    }
    crate::settings::get_effective_current_provider(db, app)
}

/// The row in use (see [`Purpose::InUse`]).
pub fn provider_in_use(db: &Database, app: &AppType) -> Result<Option<Provider>, AppError> {
    match proxy_route_row(db, app)? {
        Some(route) => Ok(Some(route)),
        None => direct_provider(db, app),
    }
}

/// The proxy route's row in proxy mode; `None` when not in proxy mode, or when the routed provider
/// doesn't exist in the database (treated as direct).
fn proxy_route_row(db: &Database, app: &AppType) -> Result<Option<Provider>, AppError> {
    let mode = mode_state(app);
    if !mode.is_proxy() {
        return Ok(None);
    }
    let Some(route) = mode.proxy_route else {
        return Ok(None);
    };
    let row = db.get_provider_by_id(&route, app.as_str())?;
    if row.is_none() {
        log::warn!(
            "{} 的代理路由 {route} 在数据库中不存在，按直连指针处理",
            app.as_str()
        );
    }
    Ok(row)
}

/// The row the direct pointer points to.
pub fn direct_provider(db: &Database, app: &AppType) -> Result<Option<Provider>, AppError> {
    match provider_for(db, app, Purpose::Direct)? {
        Some(id) => db.get_provider_by_id(&id, app.as_str()),
        None => Ok(None),
    }
}

/// The direct pointer recorded locally on the device (no existence check, no fallback to the DB).
/// Only for rollback when a switch fails: rollback has to restore the local record to exactly what
/// it was.
pub fn local_direct_pointer(app: &AppType) -> Option<String> {
    crate::settings::get_current_provider(app)
}

/// Check before deletion: it counts as in use if the local record, the DB's `is_current` or the
/// proxy route points at it anywhere.
pub fn is_referenced(db: &Database, app: &AppType, id: &str) -> Result<bool, AppError> {
    if crate::settings::get_current_provider(app).as_deref() == Some(id)
        || db.get_current_provider(app.as_str())?.as_deref() == Some(id)
    {
        return Ok(true);
    }
    Ok(mode_state(app).routes_to(id))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    /// The places that read the direct pointer directly: the definitions, this file, and write
    /// paths that only care about the direct pointer.
    const ALLOWED: &[&str] = &[
        "settings.rs",
        "database/dao/providers.rs",
        "mode/current.rs",
    ];

    fn scan(dir: &Path, root: &Path, hits: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, root, hits);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if ALLOWED.contains(&relative.as_str()) {
                continue;
            }
            let text = fs::read_to_string(&path).unwrap();
            // Test modules may read and write it directly to set up data; only production code is
            // checked: top-level `#[cfg(test)] mod xxx { … }` is skipped (up to the next `}` at
            // column zero).
            let mut in_tests = false;
            let mut previous = "";
            for (index, line) in text.lines().enumerate() {
                if in_tests {
                    in_tests = line != "}";
                    previous = line;
                    continue;
                }
                if previous == "#[cfg(test)]" && line.starts_with("mod ") && line.ends_with('{') {
                    in_tests = true;
                    previous = line;
                    continue;
                }
                previous = line;
                if line.contains("get_effective_current_provider(")
                    || line.contains(".get_current_provider(")
                    || line.contains("settings::get_current_provider(")
                {
                    hits.push(format!("{relative}:{}: {}", index + 1, line.trim()));
                }
            }
        }
    }

    #[test]
    fn current_provider_is_read_through_provider_for() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut hits = Vec::new();
        scan(&root, &root, &mut hits);
        assert!(
            hits.is_empty(),
            "读当前供应商要经 mode::current::provider_for 并说明用途（直连指针还是正在用的那家）:\n{}",
            hits.join("\n")
        );
    }
}
