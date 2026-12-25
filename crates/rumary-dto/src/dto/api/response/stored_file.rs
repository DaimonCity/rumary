use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct StoredFileResponse {
    pub sha256: String,
    pub sha1: String,
    pub size: i64,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub usage_count: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BuildFileResponse {
    pub path: String,
    pub required: bool,
    /// `null`: конфигурация исключает общий файл.
    pub file: Option<StoredFileResponse>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ConfigurationFilesResponse {
    pub shared: Vec<BuildFileResponse>,
    pub overrides: Vec<BuildFileResponse>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ImportFilesResponse {
    pub added: Vec<String>,
    /// Содержимое уже есть в хранилище.
    pub duplicates: Vec<String>,
    /// Недавно менялись, возможно ещё копируются.
    pub skipped: Vec<String>,
    pub failed: Vec<ImportFailure>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ImportFailure {
    pub path: String,
    pub error: String,
}
