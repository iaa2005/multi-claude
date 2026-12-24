//! "My icons": the library of custom icons the user has uploaded
//!
//! Stored as a JSON array under the `custom_icons` key of the settings table, and synced to the
//! cloud with it. The icon library is only material to pick from: when a provider selects an icon,
//! `providers.icon` stores the image itself (a data URI), not the id here, so deleting or renaming
//! an entry in the library does not affect providers that already use it.

use serde::{Deserialize, Serialize};

use crate::database::{lock_conn, to_json_string, Database};
use crate::error::AppError;

/// The settings key of the icon library; the import cleanup (`services/provider/icon.rs`) also
/// looks it up by this key
pub const CUSTOM_ICONS_KEY: &str = "custom_icons";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomIconEntry {
    pub id: String,
    pub name: String,
    /// `data:image/png;base64,…`, the same format as custom icons in `providers.icon`
    pub data: String,
    #[serde(default)]
    pub created_at: i64,
    /// Fields written by a newer version are read in and written back unchanged
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Database {
    /// Read the icon library in array order (newest uploads first).
    ///
    /// Entries that cannot be parsed are skipped, so that one bad record does not block the whole
    /// library; if the array itself cannot be parsed, it is treated as an empty library.
    pub fn get_custom_icons(&self) -> Result<Vec<CustomIconEntry>, AppError> {
        let Some(raw) = self.get_setting(CUSTOM_ICONS_KEY)? else {
            return Ok(Vec::new());
        };
        let Ok(values) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) else {
            log::warn!("图标库数据无法解析，按空库处理");
            return Ok(Vec::new());
        };
        Ok(values
            .into_iter()
            .filter_map(|value| serde_json::from_value(value).ok())
            .collect())
    }

    pub fn save_custom_icons(&self, icons: &[CustomIconEntry]) -> Result<(), AppError> {
        let json = to_json_string(&icons)?;
        let conn = lock_conn!(self.conn);
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            [CUSTOM_ICONS_KEY, &json],
        )
        .map_err(|e| AppError::Database(e.to_string()))?;
        Ok(())
    }
}
