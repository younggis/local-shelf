use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;
use crate::model::Settings;

const SETTINGS_KEY: &str = "app.settings";
pub const KEY_LAST_SCHEDULED_RUN: &str = "schedule.last_scheduled_run";
pub const KEY_LAST_SUCCESS: &str = "schedule.last_success_at";

pub fn get_raw(conn: &Connection, key: &str) -> Result<Option<String>> {
    let value = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(value)
}

pub fn set_raw(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings(key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = ?2, updated_at = ?3",
        params![key, value, crate::db::now()],
    )?;
    Ok(())
}

pub fn load(conn: &Connection) -> Result<Settings> {
    let raw = get_raw(conn, SETTINGS_KEY)?;
    match raw {
        Some(json) => {
            let mut settings: Settings = serde_json::from_str(&json).unwrap_or_default();
            // Older settings files silently gain new fields with their defaults.
            if settings.daily_time.is_empty() {
                settings.daily_time = "23:00".to_string();
            }
            if settings.embedding_model.is_empty() {
                settings.embedding_model = "bge-m3".to_string();
            }
            if settings.embedding_dims == 0 {
                settings.embedding_dims = 1024;
            }
            Ok(settings)
        }
        None => Ok(Settings::default()),
    }
}

pub fn save(conn: &Connection, settings: &Settings) -> Result<()> {
    let json = serde_json::to_string(settings)?;
    set_raw(conn, SETTINGS_KEY, &json)
}
