//! Custom icons for providers.
//!
//! `providers.icon` originally stored only built-in icon names, and user-uploaded images go into
//! the same column: the frontend shrinks the image to a small PNG and writes it as
//! `data:image/png;base64,…`, so it syncs and copies along with the row data.
//! The original files (SVG, JPEG with EXIF, etc.) don't go into the database. On save,
//! [`validate_icon`] fully decodes it once; SQL import and cloud sync don't go through saving, so
//! [`strip_invalid_custom_icons`] cleans them in the staging database (the `providers` table, the
//! universal provider JSON in settings and the "My icons" library all need cleaning).
//! "My icons" are images the user has uploaded before, stored under the `custom_icons` key in
//! settings for the picker to reuse.
//! When rendering, the frontend has another check of the same length, width and height as a safety
//! net (`src/utils/customIcon.ts`).

use std::io::Cursor;

use base64::Engine;
use rusqlite::{params, Connection, OptionalExtension};

use crate::database::{CustomIconEntry, Database, CUSTOM_ICONS_KEY};
use crate::error::AppError;

/// Prefix of custom icons, matching `CUSTOM_ICON_PREFIX` in the frontend
/// `src/utils/customIcon.ts`.
pub const CUSTOM_ICON_PREFIX: &str = "data:image/png;base64,";

/// Length limit of the whole data URI, matching the frontend's `MAX_CUSTOM_ICON_LENGTH`.
/// The frontend outputs a 96×96 PNG, which in the worst case (incompressible) is about 50 KB after
/// base64.
pub const MAX_CUSTOM_ICON_LENGTH: usize = 64 * 1024;

/// PNG width/height limit, matching the frontend's `MAX_CUSTOM_ICON_DIMENSION`. The frontend only
/// outputs 96×96, so just leave some headroom.
const MAX_CUSTOM_ICON_DIMENSION: u32 = 256;

/// Memory allowed to be allocated while decoding: 256×256 16-bit RGBA is 512 KiB, with double the
/// headroom
const DECODE_LIMIT_BYTES: usize = 1024 * 1024;

/// Whether it is a custom icon (any value starting with `data:` counts; [`validate_icon`] decides
/// whether it is valid).
pub fn is_custom_icon(icon: &str) -> bool {
    icon.starts_with("data:")
}

/// Validate `icon` before saving a provider.
///
/// Only handles values starting with `data:`; other strings are let through as icon names as
/// before (the frontend shows the first letter when there is no matching built-in icon), otherwise
/// old values already in the database would keep users from even saving edits.
pub fn validate_icon(icon: Option<&str>) -> Result<(), AppError> {
    match icon {
        Some(icon) if is_custom_icon(icon) && !is_valid_custom_icon(icon) => {
            Err(AppError::localized(
                "provider.icon.invalid",
                "自定义图标无效，请重新上传",
                "The custom icon is invalid, please upload it again",
            ))
        }
        _ => Ok(()),
    }
}

/// Fully decode once: signature, chunk checksums and pixel data must all be intact, width and
/// height within limits, and decoding memory bounded.
fn is_valid_custom_icon(icon: &str) -> bool {
    if icon.len() > MAX_CUSTOM_ICON_LENGTH {
        return false;
    }
    let Some(encoded) = icon.strip_prefix(CUSTOM_ICON_PREFIX) else {
        return false;
    };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
        return false;
    };
    let decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes.as_slice()),
        png::Limits {
            bytes: DECODE_LIMIT_BYTES,
        },
    );
    let Ok(mut reader) = decoder.read_info() else {
        return false;
    };
    let (width, height) = reader.info().size();
    // Check width and height before allocating the pixel buffer
    if width == 0
        || height == 0
        || width > MAX_CUSTOM_ICON_DIMENSION
        || height > MAX_CUSTOM_ICON_DIMENSION
    {
        return false;
    }
    let Some(size) = reader.output_buffer_size() else {
        return false;
    };
    let mut buf = vec![0; size];
    reader.next_frame(&mut buf).is_ok() && reader.finish().is_ok()
}

/// Called by SQL import and cloud sync before replacing the main database: clear the invalid
/// custom icons in the staging database (falling back to the first letter), keeping the rest of
/// the data as is, so one bad icon doesn't block the whole backup. Returns the number cleared.
///
/// Icons live in three places: the `providers.icon` column, the JSON under the
/// `universal_providers` key of the settings table (universal providers, copied as is to child
/// providers when synced to apps), and the icon library under the `custom_icons` key (written into
/// a provider as is once selected). All three need cleaning.
pub fn strip_invalid_custom_icons(conn: &Connection) -> Result<usize, AppError> {
    let db_err = |e: rusqlite::Error| AppError::Database(e.to_string());

    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, app_type, icon FROM providers WHERE icon LIKE 'data:%'")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?;
        rows
    };
    let mut stripped = 0;
    for (id, app_type, icon) in rows {
        if is_valid_custom_icon(&icon) {
            continue;
        }
        conn.execute(
            "UPDATE providers SET icon = NULL, icon_color = NULL WHERE id = ?1 AND app_type = ?2",
            params![id, app_type],
        )
        .map_err(db_err)?;
        stripped += 1;
    }

    stripped += strip_invalid_universal_icons(conn)?;
    stripped += strip_invalid_library_icons(conn)?;

    if stripped > 0 {
        log::warn!("导入的数据里有 {stripped} 个无效的自定义图标，已清空");
    }
    Ok(stripped)
}

/// Rewrite the JSON as is, without going through the `UniversalProvider` struct: unknown fields
/// written by newer versions must be preserved.
/// If the JSON can't be parsed, leave it alone and let whoever reads it report the error.
fn strip_invalid_universal_icons(conn: &Connection) -> Result<usize, AppError> {
    let db_err = |e: rusqlite::Error| AppError::Database(e.to_string());
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'universal_providers'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;
    let Some(raw) = raw else {
        return Ok(0);
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Ok(0);
    };
    let Some(providers) = value.as_object_mut() else {
        return Ok(0);
    };
    let mut stripped = 0;
    for provider in providers.values_mut() {
        let Some(provider) = provider.as_object_mut() else {
            continue;
        };
        let invalid = provider
            .get("icon")
            .and_then(|icon| icon.as_str())
            .is_some_and(|icon| is_custom_icon(icon) && !is_valid_custom_icon(icon));
        if invalid {
            provider.remove("icon");
            provider.remove("iconColor");
            stripped += 1;
        }
    }
    if stripped > 0 {
        conn.execute(
            "UPDATE settings SET value = ?1 WHERE key = 'universal_providers'",
            params![value.to_string()],
        )
        .map_err(db_err)?;
    }
    Ok(stripped)
}

/// Delete entries in the icon library whose `data` is not a valid custom icon entirely. As with
/// universal providers, rewrite as JSON and keep the unknown fields of the remaining entries; if
/// the array can't be parsed, leave it alone (it is treated as an empty library when read).
fn strip_invalid_library_icons(conn: &Connection) -> Result<usize, AppError> {
    let db_err = |e: rusqlite::Error| AppError::Database(e.to_string());
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [CUSTOM_ICONS_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;
    let Some(raw) = raw else {
        return Ok(0);
    };
    let Ok(mut entries) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) else {
        return Ok(0);
    };
    let before = entries.len();
    entries.retain(|entry| {
        entry
            .get("data")
            .and_then(|data| data.as_str())
            .is_some_and(is_valid_custom_icon)
    });
    let stripped = before - entries.len();
    if stripped > 0 {
        conn.execute(
            "UPDATE settings SET value = ?1 WHERE key = ?2",
            params![
                serde_json::Value::Array(entries).to_string(),
                CUSTOM_ICONS_KEY
            ],
        )
        .map_err(db_err)?;
    }
    Ok(stripped)
}

// --- My icons (icon library) ---

/// Limit on the number of icon library entries: each 96×96 PNG is usually a few KB, under 64 KiB
/// at worst, and the whole library lives in one settings value, read at once when the picker opens
pub const MAX_LIBRARY_ICONS: usize = 100;

/// Name length limit (in characters)
pub const MAX_LIBRARY_NAME_CHARS: usize = 64;

/// Result of [`add_library_icon`]: when the same image is already in the library, the original
/// entry is returned and `existed` is true
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddLibraryIconResult {
    pub icon: CustomIconEntry,
    pub existed: bool,
}

fn normalize_library_name(name: &str) -> Result<String, AppError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::localized(
            "customIcon.nameEmpty",
            "请给图标起个名字",
            "Please name the icon",
        ));
    }
    if name.chars().count() > MAX_LIBRARY_NAME_CHARS {
        return Err(AppError::localized(
            "customIcon.nameTooLong",
            format!("图标名称不能超过 {MAX_LIBRARY_NAME_CHARS} 个字符"),
            format!("The icon name cannot exceed {MAX_LIBRARY_NAME_CHARS} characters"),
        ));
    }
    Ok(name.to_string())
}

fn library_icon_not_found() -> AppError {
    AppError::localized(
        "customIcon.notFound",
        "这个图标已经不在「我的图标」里了",
        "This icon is no longer in My Icons",
    )
}

pub fn list_library_icons(db: &Database) -> Result<Vec<CustomIconEntry>, AppError> {
    db.get_custom_icons()
}

/// Store into the icon library, newest first. The image is fully validated just as when saving a
/// provider; if the same image is already in the library it isn't stored again and the original
/// entry is returned (name unchanged).
pub fn add_library_icon(
    db: &Database,
    name: &str,
    data: &str,
) -> Result<AddLibraryIconResult, AppError> {
    let name = normalize_library_name(name)?;
    if !is_valid_custom_icon(data) {
        return Err(AppError::localized(
            "provider.icon.invalid",
            "自定义图标无效，请重新上传",
            "The custom icon is invalid, please upload it again",
        ));
    }
    let mut icons = db.get_custom_icons()?;
    if let Some(existing) = icons.iter().find(|icon| icon.data == data) {
        return Ok(AddLibraryIconResult {
            icon: existing.clone(),
            existed: true,
        });
    }
    if icons.len() >= MAX_LIBRARY_ICONS {
        return Err(AppError::localized(
            "customIcon.libraryFull",
            format!("「我的图标」最多存 {MAX_LIBRARY_ICONS} 个，请先删掉一些"),
            format!("My Icons holds up to {MAX_LIBRARY_ICONS} icons, please delete some first"),
        ));
    }
    let icon = CustomIconEntry {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        data: data.to_string(),
        created_at: chrono::Utc::now().timestamp_millis(),
        extra: serde_json::Map::new(),
    };
    icons.insert(0, icon.clone());
    db.save_custom_icons(&icons)?;
    Ok(AddLibraryIconResult {
        icon,
        existed: false,
    })
}

pub fn rename_library_icon(
    db: &Database,
    id: &str,
    name: &str,
) -> Result<CustomIconEntry, AppError> {
    let name = normalize_library_name(name)?;
    let mut icons = db.get_custom_icons()?;
    let icon = icons
        .iter_mut()
        .find(|icon| icon.id == id)
        .ok_or_else(library_icon_not_found)?;
    icon.name = name;
    let renamed = icon.clone();
    db.save_custom_icons(&icons)?;
    Ok(renamed)
}

/// Only delete the icon library entry; providers that already picked this image store it
/// themselves and are unaffected.
/// If the entry no longer exists (e.g. another device deleted it and it synced over), do nothing.
pub fn delete_library_icon(db: &Database, id: &str) -> Result<(), AppError> {
    let mut icons = db.get_custom_icons()?;
    let before = icons.len();
    icons.retain(|icon| icon.id != id);
    if icons.len() != before {
        db.save_custom_icons(&icons)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generate a PNG with a real encoder
    fn encode_png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let pixels: Vec<u8> = (0..width * height * 4).map(|i| (i % 251) as u8).collect();
            writer.write_image_data(&pixels).unwrap();
        }
        out
    }

    fn data_uri(bytes: &[u8]) -> String {
        format!(
            "{CUSTOM_ICON_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    #[test]
    fn accepts_builtin_names_and_empty() {
        assert!(validate_icon(None).is_ok());
        assert!(validate_icon(Some("claude")).is_ok());
        // The database may contain arbitrary strings written by older deep links, and editing
        // must not fail to save because of them
        assert!(validate_icon(Some("https://example.com/logo.png")).is_ok());
    }

    #[test]
    fn accepts_a_real_small_png() {
        assert!(validate_icon(Some(&data_uri(&encode_png(96, 96)))).is_ok());
    }

    #[test]
    fn rejects_truncated_or_header_only_png() {
        let png = encode_png(96, 96);
        // Only signature + IHDR, no pixel data
        assert!(validate_icon(Some(&data_uri(&png[..33]))).is_err());
        // Pixel data cut off halfway
        assert!(validate_icon(Some(&data_uri(&png[..png.len() / 2]))).is_err());
        // Missing IEND
        assert!(validate_icon(Some(&data_uri(&png[..png.len() - 12]))).is_err());
        // Corrupt one byte, so the chunk checksum no longer matches
        let mut corrupted = png.clone();
        let mid = corrupted.len() / 2;
        corrupted[mid] ^= 0xff;
        assert!(validate_icon(Some(&data_uri(&corrupted))).is_err());
    }

    #[test]
    fn rejects_other_data_uris() {
        let svg = format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode("<svg onload=\"alert(1)\"/>")
        );
        assert!(validate_icon(Some(&svg)).is_err());
        assert!(validate_icon(Some("data:image/png;base64,!!!not-base64")).is_err());
        assert!(validate_icon(Some(&data_uri(b"GIF89a-padding-padding-padding"))).is_err());
    }

    #[test]
    fn rejects_oversized_png() {
        assert!(validate_icon(Some(&data_uri(&encode_png(300, 10)))).is_err());

        let mut big = encode_png(96, 96);
        big.resize(MAX_CUSTOM_ICON_LENGTH, 0);
        assert!(validate_icon(Some(&data_uri(&big))).is_err());
    }

    #[test]
    fn strips_only_invalid_icons_from_imported_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE providers (id TEXT, app_type TEXT, icon TEXT, icon_color TEXT);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);",
        )
        .unwrap();
        let good = data_uri(&encode_png(96, 96));
        let too_long = format!("{CUSTOM_ICON_PREFIX}{}", "A".repeat(MAX_CUSTOM_ICON_LENGTH));
        for (id, icon) in [
            ("good", good.as_str()),
            ("long", too_long.as_str()),
            ("builtin", "claude"),
        ] {
            conn.execute(
                "INSERT INTO providers VALUES (?1, 'claude', ?2, '#fff')",
                params![id, icon],
            )
            .unwrap();
        }

        assert_eq!(strip_invalid_custom_icons(&conn).unwrap(), 1);

        let icon_of = |id: &str| -> Option<String> {
            conn.query_row(
                "SELECT icon FROM providers WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert_eq!(icon_of("good"), Some(good.clone()));
        assert_eq!(icon_of("long"), None);
        assert_eq!(icon_of("builtin"), Some("claude".to_string()));
    }

    #[test]
    fn strips_invalid_icons_from_universal_providers_and_keeps_other_fields() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE providers (id TEXT, app_type TEXT, icon TEXT, icon_color TEXT);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);",
        )
        .unwrap();
        let good = data_uri(&encode_png(96, 96));
        let header_only = data_uri(&encode_png(96, 96)[..33]);
        let universal = serde_json::json!({
            "u1": { "id": "u1", "name": "Bad", "icon": header_only, "iconColor": "#fff", "futureField": 1 },
            "u2": { "id": "u2", "name": "Good", "icon": good },
            "u3": { "id": "u3", "name": "Builtin", "icon": "claude" },
        });
        conn.execute(
            "INSERT INTO settings VALUES ('universal_providers', ?1)",
            params![universal.to_string()],
        )
        .unwrap();

        assert_eq!(strip_invalid_custom_icons(&conn).unwrap(), 1);

        let raw: String = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'universal_providers'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let after: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(after["u1"].get("icon").is_none());
        assert!(after["u1"].get("iconColor").is_none());
        assert_eq!(after["u1"]["futureField"], 1);
        assert_eq!(after["u2"]["icon"], good);
        assert_eq!(after["u3"]["icon"], "claude");
    }

    #[test]
    fn strips_invalid_entries_from_icon_library_and_keeps_others() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE providers (id TEXT, app_type TEXT, icon TEXT, icon_color TEXT);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);",
        )
        .unwrap();
        let good = data_uri(&encode_png(96, 96));
        let header_only = data_uri(&encode_png(96, 96)[..33]);
        let library = serde_json::json!([
            { "id": "a", "name": "Good", "data": good, "futureField": 1 },
            { "id": "b", "name": "Bad", "data": header_only },
            { "id": "c", "name": "Builtin", "data": "claude" },
            { "id": "d", "name": "No data" },
        ]);
        conn.execute(
            "INSERT INTO settings VALUES ('custom_icons', ?1)",
            params![library.to_string()],
        )
        .unwrap();

        assert_eq!(strip_invalid_custom_icons(&conn).unwrap(), 3);

        let raw: String = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'custom_icons'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            value,
            serde_json::json!([{ "id": "a", "name": "Good", "data": good, "futureField": 1 }])
        );
    }

    #[test]
    fn library_add_dedupes_validates_and_puts_newest_first() {
        let db = Database::memory().unwrap();
        let first = data_uri(&encode_png(96, 96));
        let second = data_uri(&encode_png(64, 64));

        let added = add_library_icon(&db, "  Relay  ", &first).unwrap();
        assert!(!added.existed);
        assert_eq!(added.icon.name, "Relay");

        // The same image isn't stored twice, and the name isn't changed either
        let again = add_library_icon(&db, "Other", &first).unwrap();
        assert!(again.existed);
        assert_eq!(again.icon.id, added.icon.id);
        assert_eq!(again.icon.name, "Relay");

        add_library_icon(&db, "Second", &second).unwrap();
        let names: Vec<_> = list_library_icons(&db)
            .unwrap()
            .into_iter()
            .map(|icon| icon.name)
            .collect();
        assert_eq!(names, ["Second", "Relay"]);

        assert!(add_library_icon(&db, " ", &second).is_err());
        assert!(add_library_icon(&db, &"x".repeat(MAX_LIBRARY_NAME_CHARS + 1), &second).is_err());
        assert!(add_library_icon(&db, "Name", "claude").is_err());
        let header_only = data_uri(&encode_png(96, 96)[..33]);
        assert!(add_library_icon(&db, "Name", &header_only).is_err());
        assert_eq!(list_library_icons(&db).unwrap().len(), 2);
    }

    #[test]
    fn library_rename_and_delete_keep_unknown_fields() {
        let db = Database::memory().unwrap();
        let good = data_uri(&encode_png(96, 96));
        db.set_setting(
            CUSTOM_ICONS_KEY,
            &serde_json::json!([
                { "id": "a", "name": "Old", "data": good, "createdAt": 1, "futureField": true },
                { "id": "b", "name": "Gone", "data": good },
            ])
            .to_string(),
        )
        .unwrap();

        let renamed = rename_library_icon(&db, "a", "New").unwrap();
        assert_eq!(renamed.name, "New");
        assert!(rename_library_icon(&db, "missing", "New").is_err());
        assert!(rename_library_icon(&db, "a", "").is_err());

        delete_library_icon(&db, "b").unwrap();
        delete_library_icon(&db, "missing").unwrap();

        let raw = db.get_setting(CUSTOM_ICONS_KEY).unwrap().unwrap();
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            value,
            serde_json::json!([
                { "id": "a", "name": "New", "data": good, "createdAt": 1, "futureField": true }
            ])
        );
    }

    #[test]
    fn library_is_capped() {
        let db = Database::memory().unwrap();
        let entries: Vec<_> = (0..MAX_LIBRARY_ICONS)
            .map(|i| CustomIconEntry {
                id: i.to_string(),
                name: i.to_string(),
                data: format!("{CUSTOM_ICON_PREFIX}{i}"),
                created_at: 0,
                extra: serde_json::Map::new(),
            })
            .collect();
        db.save_custom_icons(&entries).unwrap();
        assert!(add_library_icon(&db, "One more", &data_uri(&encode_png(96, 96))).is_err());
    }
}
