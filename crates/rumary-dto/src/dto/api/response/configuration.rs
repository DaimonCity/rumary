use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
pub struct ConfigurationsResponse {
    pub configurations: Vec<GetConfigurationResponse>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GetConfigurationResponse {
    pub id: Uuid,
    pub icon: Option<String>,
    pub dir_name: String,
    pub display_name: String,
    pub instance_id: Uuid,

    /// Папки, где лаунчер удаляет всё, чего нет в `files`.
    pub hard_dirs: Vec<String>,
    /// Папки, где файлы игрока остаются.
    pub soft_dirs: Vec<String>,
    pub files: HashMap<String, File>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct File {
    pub sha1: String,
    pub sha256: String,
    pub size: i64,
    #[serde(rename = "type")]
    pub file_type: FileType,
    /// Путь на этом же сервере API.
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileType {
    Required,
    Optional,
}
