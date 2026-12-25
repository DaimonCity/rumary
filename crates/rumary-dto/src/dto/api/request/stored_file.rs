use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct UploadFileQuery {
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BuildPathQuery {
    pub path: String,
}

/// Добавляет файлы или заменяет те, что уже стоят по этим путям.
#[derive(Debug, Serialize, Deserialize)]
pub struct SetBuildFilesRequest {
    pub files: Vec<SetBuildFileRequest>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetBuildFileRequest {
    pub path: String,
    /// `null` исключает общий файл, допустим только у конфигурации.
    pub sha256: Option<String>,
    #[serde(default = "required_by_default")]
    pub required: bool,
}

fn required_by_default() -> bool {
    true
}
