//! Zentrale Pfadauflösung für Nox (Daten-, Log-, Export- und Cache-Verzeichnisse).

use std::env;
use std::path::{Path, PathBuf};

/// Name des Portable-Markers neben der EXE.
const PORTABLE_MARKER: &str = "nox.portable";

/// Verzeichnisname für App- und Cache-Daten unter dem OS-Standardpfad.
const APP_DIR_NAME: &str = "Nox";

/// True, wenn eine Datei `nox.portable` neben der aktuellen EXE existiert.
fn is_portable() -> bool {
    match env::current_exe() {
        Ok(exe) => match exe.parent() {
            Some(dir) => dir.join(PORTABLE_MARKER).is_file(),
            None => false,
        },
        Err(_) => false,
    }
}

/// Basis-Verzeichnis für alle Nox-Daten.
///
/// Reihenfolge:
/// 1. Env-Override `NOX_DATA_DIR` (wenn gesetzt und nicht leer).
/// 2. Portable-Modus: Verzeichnis neben der EXE, wenn dort `nox.portable` liegt.
/// 3. OS-Datenverzeichnis + "Nox" (Windows: `%APPDATA%\Nox`).
pub fn config_dir() -> PathBuf {
    if let Ok(dir) = env::var("NOX_DATA_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if is_portable() {
        if let Ok(exe) = env::current_exe() {
            if let Some(parent) = exe.parent() {
                return parent.to_path_buf();
            }
        }
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR_NAME)
}

/// Pfad der SQLite-Datenbank innerhalb von `config_dir()`.
pub fn db_path() -> PathBuf {
    config_dir().join("nox.db")
}

/// Verzeichnis für Logdateien innerhalb von `config_dir()`.
pub fn log_dir() -> PathBuf {
    config_dir().join("logs")
}

/// Verzeichnis für Exporte innerhalb von `config_dir()`.
pub fn export_dir() -> PathBuf {
    config_dir().join("export")
}

/// Cache-Verzeichnis: Env-Override `NOX_CACHE_DIR`, sonst OS-Cache-Verzeichnis
/// + "Nox" + "cache" (Windows: `%LOCALAPPDATA%\Nox\cache`).
pub fn cache_dir() -> PathBuf {
    if let Ok(dir) = env::var("NOX_CACHE_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR_NAME)
        .join("cache")
}

/// Legt alle benötigten Verzeichnisse an (ignoriert vorhandene Ordner).
pub fn ensure_dirs() -> std::io::Result<()> {
    std::fs::create_dir_all(config_dir())?;
    std::fs::create_dir_all(log_dir())?;
    std::fs::create_dir_all(export_dir())?;
    std::fs::create_dir_all(cache_dir())?;
    Ok(())
}

/// Tauri-Command: Datenordner als String für die Einstellungen.
#[tauri::command]
pub fn nox_data_dir() -> String {
    config_dir().display().to_string()
}

/// Hilfsfunktion für Aufrufer, die einen Pfad als String brauchen.
pub fn to_string_lossy(path: &Path) -> String {
    path.display().to_string()
}
