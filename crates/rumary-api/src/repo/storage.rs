use crate::error::{AppError, AppResult};
use crate::repo::db::PostgresRepo;
use crate::repo::repository::StorageRepository;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rumary_dto::domain::api::value_object::configuration::ConfigurationId;
use rumary_dto::domain::api::value_object::file::{BuildPath, FileHash};
use rumary_dto::domain::api::value_object::instance::InstanceId;
use rumary_dto::domain::api::value_object::user::UserId;
use rumary_dto::domain::api::{BuildFile, NewStoredFile, SetBuildFile, StoredFile};
use uuid::Uuid;

/// Колонки файла `s` вместе с числом мест, где он используется.
macro_rules! stored_file_columns {
    () => {
        "s.sha256, s.sha1, s.size, s.name, s.created_at, \
         (SELECT count(*) FROM instance_files u WHERE u.sha256 = s.sha256) \
         + (SELECT count(*) FROM configuration_files u WHERE u.sha256 = s.sha256) \
         + (SELECT count(*) FROM launcher_releases u WHERE u.sha256 = s.sha256) AS usage_count"
    };
}

#[derive(sqlx::FromRow)]
struct StoredFileRow {
    sha256: String,
    sha1: String,
    size: i64,
    name: String,
    created_at: DateTime<Utc>,
    usage_count: i64,
}

impl TryFrom<StoredFileRow> for StoredFile {
    type Error = AppError;

    fn try_from(row: StoredFileRow) -> AppResult<Self> {
        Ok(Self {
            sha256: row.sha256.try_into()?,
            sha1: row.sha1,
            size: row.size,
            name: row.name,
            created_at: row.created_at,
            usage_count: row.usage_count,
        })
    }
}

/// Колонки файла пусты, если конфигурация исключает общий файл.
#[derive(sqlx::FromRow)]
struct BuildFileRow {
    path: String,
    required: bool,
    sha256: Option<String>,
    sha1: Option<String>,
    size: Option<i64>,
    name: Option<String>,
    created_at: Option<DateTime<Utc>>,
    usage_count: i64,
}

impl TryFrom<BuildFileRow> for BuildFile {
    type Error = AppError;

    fn try_from(row: BuildFileRow) -> AppResult<Self> {
        let file = match (row.sha256, row.sha1, row.size, row.name, row.created_at) {
            (Some(sha256), Some(sha1), Some(size), Some(name), Some(created_at)) => {
                Some(StoredFile {
                    sha256: sha256.try_into()?,
                    sha1,
                    size,
                    name,
                    created_at,
                    usage_count: row.usage_count,
                })
            }
            _ => None,
        };
        Ok(Self { path: row.path, required: row.required, file })
    }
}

fn into_build_files(rows: Vec<BuildFileRow>) -> AppResult<Vec<BuildFile>> {
    rows.into_iter().map(TryInto::try_into).collect()
}

/// Файл, на который ссылается состав, должен быть в хранилище.
fn map_missing_file(err: sqlx::Error) -> AppError {
    match &err {
        sqlx::Error::Database(db_err) if db_err.is_foreign_key_violation() => {
            AppError::NotFound("file or build".to_string())
        }
        _ => AppError::Database(err),
    }
}

#[async_trait]
impl StorageRepository for PostgresRepo {
    type Error = AppError;

    async fn save_file(&self, file: NewStoredFile, author: UserId) -> AppResult<bool> {
        let result = sqlx::query(
            "INSERT INTO stored_files (sha256, sha1, size, name, created_by)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (sha256) DO NOTHING",
        )
        .bind(file.sha256.as_str())
        .bind(file.sha1)
        .bind(file.size)
        .bind(file.name.as_str())
        .bind(Uuid::from(author))
        .execute(&self.get_pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn get_file(&self, sha256: &FileHash) -> AppResult<StoredFile> {
        sqlx::query_as::<_, StoredFileRow>(concat!(
            "SELECT ",
            stored_file_columns!(),
            " FROM stored_files s WHERE s.sha256 = $1"
        ))
        .bind(sha256.as_str())
        .fetch_optional(&self.get_pool())
        .await?
        .ok_or_else(|| AppError::NotFound("file".to_string()))?
        .try_into()
    }

    async fn list_files(&self) -> AppResult<Vec<StoredFile>> {
        sqlx::query_as::<_, StoredFileRow>(concat!(
            "SELECT ",
            stored_file_columns!(),
            " FROM stored_files s ORDER BY lower(s.name), s.created_at DESC"
        ))
        .fetch_all(&self.get_pool())
        .await?
        .into_iter()
        .map(TryInto::try_into)
        .collect()
    }

    async fn delete_file(&self, sha256: &FileHash) -> AppResult<()> {
        let result = sqlx::query("DELETE FROM stored_files WHERE sha256 = $1")
            .bind(sha256.as_str())
            .execute(&self.get_pool())
            .await
            .map_err(|err| match &err {
                sqlx::Error::Database(db_err) if db_err.is_foreign_key_violation() => {
                    AppError::Conflict("file is in use".to_string())
                }
                _ => AppError::Database(err),
            })?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound("file".to_string()));
        }
        Ok(())
    }

    async fn list_instance_files(&self, id: InstanceId) -> AppResult<Vec<BuildFile>> {
        let rows = sqlx::query_as::<_, BuildFileRow>(concat!(
            "SELECT e.path, e.required, ",
            stored_file_columns!(),
            " FROM instance_files e JOIN stored_files s ON s.sha256 = e.sha256
              WHERE e.instance_id = $1 ORDER BY lower(e.path)"
        ))
        .bind(Uuid::from(id))
        .fetch_all(&self.get_pool())
        .await?;
        into_build_files(rows)
    }

    async fn set_instance_files(
        &self,
        id: InstanceId,
        files: Vec<SetBuildFile>,
    ) -> AppResult<()> {
        let mut tx = self.get_pool().begin().await?;
        for file in files {
            let sha256 = file.sha256.ok_or_else(|| {
                AppError::Validation("shared files cannot be excluded, delete the path".to_string())
            })?;
            sqlx::query(
                "INSERT INTO instance_files (instance_id, path, sha256, required)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (instance_id, lower(path)) DO UPDATE
                 SET path = EXCLUDED.path, sha256 = EXCLUDED.sha256, required = EXCLUDED.required",
            )
            .bind(Uuid::from(id))
            .bind(file.path.as_str())
            .bind(sha256.as_str())
            .bind(file.required)
            .execute(&mut *tx)
            .await
            .map_err(map_missing_file)?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn remove_instance_file(&self, id: InstanceId, path: &BuildPath) -> AppResult<()> {
        let result = sqlx::query(
            "DELETE FROM instance_files WHERE instance_id = $1 AND lower(path) = lower($2)",
        )
        .bind(Uuid::from(id))
        .bind(path.as_str())
        .execute(&self.get_pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound("file in build".to_string()));
        }
        Ok(())
    }

    async fn list_configuration_overrides(
        &self,
        id: ConfigurationId,
    ) -> AppResult<Vec<BuildFile>> {
        let rows = sqlx::query_as::<_, BuildFileRow>(concat!(
            "SELECT e.path, e.required, ",
            stored_file_columns!(),
            " FROM configuration_files e LEFT JOIN stored_files s ON s.sha256 = e.sha256
              WHERE e.configuration_id = $1 ORDER BY lower(e.path)"
        ))
        .bind(Uuid::from(id))
        .fetch_all(&self.get_pool())
        .await?;
        into_build_files(rows)
    }

    async fn set_configuration_files(
        &self,
        id: ConfigurationId,
        files: Vec<SetBuildFile>,
    ) -> AppResult<()> {
        let mut tx = self.get_pool().begin().await?;
        for file in files {
            sqlx::query(
                "INSERT INTO configuration_files (configuration_id, path, sha256, required)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (configuration_id, lower(path)) DO UPDATE
                 SET path = EXCLUDED.path, sha256 = EXCLUDED.sha256, required = EXCLUDED.required",
            )
            .bind(Uuid::from(id))
            .bind(file.path.as_str())
            .bind(file.sha256.as_ref().map(FileHash::as_str))
            .bind(file.required)
            .execute(&mut *tx)
            .await
            .map_err(map_missing_file)?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn remove_configuration_file(
        &self,
        id: ConfigurationId,
        path: &BuildPath,
    ) -> AppResult<()> {
        let result = sqlx::query(
            "DELETE FROM configuration_files
             WHERE configuration_id = $1 AND lower(path) = lower($2)",
        )
        .bind(Uuid::from(id))
        .bind(path.as_str())
        .execute(&self.get_pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound("file in configuration".to_string()));
        }
        Ok(())
    }

    async fn resolve_configuration_files(
        &self,
        id: ConfigurationId,
        path: Option<&BuildPath>,
    ) -> AppResult<Vec<BuildFile>> {
        let rows = sqlx::query_as::<_, BuildFileRow>(concat!(
            "SELECT e.path, e.required, ",
            stored_file_columns!(),
            " FROM (
                SELECT path, sha256, required FROM configuration_files
                WHERE configuration_id = $1 AND sha256 IS NOT NULL
                UNION ALL
                SELECT i.path, i.sha256, i.required
                FROM instance_files i
                JOIN configurations c ON c.instance_id = i.instance_id
                WHERE c.id = $1 AND NOT EXISTS (
                    SELECT 1 FROM configuration_files o
                    WHERE o.configuration_id = $1 AND lower(o.path) = lower(i.path)
                )
              ) e
              JOIN stored_files s ON s.sha256 = e.sha256
              WHERE $2::text IS NULL OR lower(e.path) = lower($2)
              ORDER BY lower(e.path)"
        ))
        .bind(Uuid::from(id))
        .bind(path.map(BuildPath::as_str))
        .fetch_all(&self.get_pool())
        .await?;
        into_build_files(rows)
    }
}
