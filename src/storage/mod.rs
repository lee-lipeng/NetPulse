//! 本地持久化存储（SQLite）。

pub mod db;

use std::path::PathBuf;

/// 返回 NetPulse 的应用数据目录（`%APPDATA%\NetPulse`）。
pub fn app_data_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let dir = PathBuf::from(appdata).join("NetPulse");
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    PathBuf::from(".")
}

/// 默认数据库路径。
pub fn default_db_path() -> PathBuf {
    app_data_dir().join("netpulse.db")
}
