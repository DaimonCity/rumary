use crate::domain::api::value_object::file::{BuildPath, FileHash};
use chrono::{DateTime, Utc};

pub struct NewStoredFile {
    pub sha256: FileHash,
    pub sha1: String,
    pub size: i64,
    pub name: BuildPath,
}

#[derive(Debug, Clone)]
pub struct StoredFile {
    pub sha256: FileHash,
    pub sha1: String,
    pub size: i64,
    /// Имя при первой загрузке, при импорте вместе с подпапками.
    pub name: String,
    pub created_at: DateTime<Utc>,
    /// В скольких списках сборок и конфигураций используется файл.
    pub usage_count: i64,
}

/// Место файла в сборке. `file: None` бывает только у отличий конфигурации:
/// общий файл по этому пути исключён.
#[derive(Debug, Clone)]
pub struct BuildFile {
    pub path: String,
    pub required: bool,
    pub file: Option<StoredFile>,
}

pub struct SetBuildFile {
    pub path: BuildPath,
    pub required: bool,
    pub sha256: Option<FileHash>,
}
