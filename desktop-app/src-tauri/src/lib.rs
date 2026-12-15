use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use std::{fs, path::PathBuf};
use tauri::{AppHandle, Manager};

const DEFAULT_CONFIG: &str = include_str!("../../src/config.json");

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| format!("Не удалось создать папку данных: {e}"))?;
    Ok(dir)
}

fn open_db(app: &AppHandle) -> Result<Connection, String> {
    let path = data_dir(app)?.join("funnel.sqlite3");
    let conn = Connection::open(path).map_err(|e| format!("Не удалось открыть локальную базу: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA foreign_keys=ON;
         CREATE TABLE IF NOT EXISTS settings (
           key TEXT PRIMARY KEY,
           value TEXT NOT NULL,
           updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS backups (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           created_at TEXT NOT NULL,
           config_json TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS import_history (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           imported_at TEXT NOT NULL,
           file_name TEXT NOT NULL,
           sheet_name TEXT NOT NULL,
           row_count INTEGER NOT NULL
         );"
    ).map_err(|e| format!("Не удалось подготовить локальную базу: {e}"))?;
    Ok(conn)
}

fn default_config_json() -> Result<String, String> {
    let root: Value = serde_json::from_str(DEFAULT_CONFIG)
        .map_err(|e| format!("Встроенная конфигурация повреждена: {e}"))?;
    let cfg = root.get("cfg").cloned().unwrap_or(root);
    serde_json::to_string(&cfg).map_err(|e| e.to_string())
}

#[tauri::command]
fn load_config(app: AppHandle) -> Result<String, String> {
    let conn = open_db(&app)?;
    let saved: Option<String> = conn.query_row(
        "SELECT value FROM settings WHERE key='funnel_config'",
        [],
        |row| row.get(0)
    ).optional().map_err(|e| e.to_string())?;

    if let Some(json) = saved {
        serde_json::from_str::<Value>(&json)
            .map_err(|e| format!("Локальные настройки повреждены: {e}"))?;
        return Ok(json);
    }

    let json = default_config_json()?;
    conn.execute(
        "INSERT OR IGNORE INTO settings(key, value, updated_at) VALUES('funnel_config', ?1, ?2)",
        params![json, Utc::now().to_rfc3339()]
    ).map_err(|e| e.to_string())?;
    Ok(json)
}

#[tauri::command]
fn save_config(app: AppHandle, json: String) -> Result<(), String> {
    let parsed: Value = serde_json::from_str(&json)
        .map_err(|e| format!("Настройки не сохранены: некорректный JSON: {e}"))?;
    if !parsed.is_object() {
        return Err("Конфигурация должна быть JSON-объектом".into());
    }

    let mut conn = open_db(&app)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let old: Option<String> = tx.query_row(
        "SELECT value FROM settings WHERE key='funnel_config'",
        [],
        |row| row.get(0)
    ).optional().map_err(|e| e.to_string())?;

    if old.as_deref() != Some(json.as_str()) {
        if let Some(previous) = old {
            let should_backup: bool = tx.query_row(
                "SELECT NOT EXISTS(
                   SELECT 1 FROM backups
                   WHERE julianday('now') - julianday(created_at) < (5.0 / 1440.0)
                 )",
                [],
                |row| row.get(0)
            ).map_err(|e| e.to_string())?;
            if should_backup {
                tx.execute(
                    "INSERT INTO backups(created_at, config_json)
                     VALUES(strftime('%Y-%m-%dT%H:%M:%fZ','now'), ?1)",
                    params![previous]
                ).map_err(|e| e.to_string())?;
            }
        }

        tx.execute(
            "INSERT INTO settings(key, value, updated_at)
             VALUES('funnel_config', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![json, Utc::now().to_rfc3339()]
        ).map_err(|e| e.to_string())?;
    }

    tx.commit().map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct BackupInfo {
    id: i64,
    created_at: String,
}

#[tauri::command]
fn create_backup(app: AppHandle) -> Result<i64, String> {
    let conn = open_db(&app)?;
    let current: String = conn.query_row(
        "SELECT value FROM settings WHERE key='funnel_config'",
        [],
        |row| row.get(0)
    ).optional().map_err(|e| e.to_string())?
     .ok_or_else(|| "Пока нечего резервировать: настройки ещё не сохранены".to_string())?;

    conn.execute(
        "INSERT INTO backups(created_at, config_json) VALUES(?1, ?2)",
        params![Utc::now().to_rfc3339(), current]
    ).map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

#[tauri::command]
fn list_backups(app: AppHandle) -> Result<Vec<BackupInfo>, String> {
    let conn = open_db(&app)?;
    let mut stmt = conn.prepare(
        "SELECT id, created_at FROM backups ORDER BY id DESC LIMIT 100"
    ).map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], |row| Ok(BackupInfo {
        id: row.get(0)?,
        created_at: row.get(1)?,
    })).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

#[tauri::command]
fn restore_backup(app: AppHandle, id: i64) -> Result<(), String> {
    let mut conn = open_db(&app)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let backup: String = tx.query_row(
        "SELECT config_json FROM backups WHERE id=?1",
        params![id],
        |row| row.get(0)
    ).map_err(|e| format!("Резервная копия не найдена: {e}"))?;
    serde_json::from_str::<Value>(&backup)
        .map_err(|e| format!("Резервная копия повреждена: {e}"))?;

    let current: Option<String> = tx.query_row(
        "SELECT value FROM settings WHERE key='funnel_config'",
        [],
        |row| row.get(0)
    ).optional().map_err(|e| e.to_string())?;
    if let Some(current) = current {
        tx.execute(
            "INSERT INTO backups(created_at, config_json) VALUES(?1, ?2)",
            params![Utc::now().to_rfc3339(), current]
        ).map_err(|e| e.to_string())?;
    }
    tx.execute(
        "INSERT INTO settings(key, value, updated_at)
         VALUES('funnel_config', ?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![backup, Utc::now().to_rfc3339()]
    ).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

#[tauri::command]
fn record_import(app: AppHandle, file_name: String, sheet_name: String, row_count: u64) -> Result<(), String> {
    let conn = open_db(&app)?;
    conn.execute(
        "INSERT INTO import_history(imported_at, file_name, sheet_name, row_count)
         VALUES(?1, ?2, ?3, ?4)",
        params![Utc::now().to_rfc3339(), file_name, sheet_name, row_count.min(i64::MAX as u64) as i64]
    ).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn app_data_path(app: AppHandle) -> Result<String, String> {
    Ok(data_dir(&app)?.to_string_lossy().to_string())
}

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            load_config,
            save_config,
            create_backup,
            list_backups,
            restore_backup,
            record_import,
            app_data_path
        ])
        .run(tauri::generate_context!())
        .expect("Ошибка запуска NBK Funnel Desktop");
}
