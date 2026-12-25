use crate::error::{AppError, AppResult};
use crate::repo::repository::{ConfigurationRepository, InstanceRepository, SettingsRepository};
use crate::services::FileResolver;
use async_trait::async_trait;
use axum::{
    body::Body,
    http::{HeaderMap, Response},
};
use http::{StatusCode, header};
use rumary_dto::domain::api::value_object::configuration::ConfigurationId;
use rumary_dto::impl_new;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::fs::File;
use tokio_util::io::ReaderStream;

pub struct FileService {
    resolver: Arc<dyn FileResolver>,
}

impl FileService {
    pub fn new(resolver: Arc<dyn FileResolver>) -> Self {
        Self { resolver }
    }

    pub async fn stream_file(
        &self,
        config_id: ConfigurationId,
        filepath: &Path,
        headers: &HeaderMap,
        // access_level: u16,
    ) -> AppResult<Response<Body>> {
        let handle = self
            .resolver
            .resolve_file(config_id, filepath)
            .await?;

        let (file, len, modified) = match handle {
            FileHandle::LocalV1(path) => {
                let meta = tokio::fs::metadata(&path)
                    .await
                    .map_err(|_| AppError::NotFound("File not found".into()))?;
                let file = File::open(path)
                    .await
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                (file, meta.len(), meta.modified().ok())
            }
        };

        // 2. Логика ETag (теперь используем `modified` и `len`)
        let etag = modified.and_then(|m| {
            m.duration_since(std::time::SystemTime::UNIX_EPOCH)
                .ok()
                .map(|d| format!("W/\"{}-{}\"", d.as_secs(), len))
        });

        // 3. Проверка If-None-Match
        if let Some(etag_str) = &etag
            && let Some(if_none_match) = headers.get(header::IF_NONE_MATCH)
            && if_none_match == etag_str.as_str()
        {
            return Ok(Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .body(Body::empty())?);
        }

        // 4. Формирование ответа с заголовками
        let mut builder = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, len)
            .header(header::CACHE_CONTROL, "public, max-age=86400");

        if let Some(etag_str) = etag {
            builder = builder.header(header::ETAG, etag_str);
        }

        Ok(builder.body(Body::from_stream(ReaderStream::new(file)))?)
    }
}

pub enum FileHandle {
    LocalV1(PathBuf),
    // В будущем: S3Object { bucket: String, key: String }
}

pub struct LocalFileResolver {
    config_repo: Arc<dyn ConfigurationRepository<Error = AppError>>,
    instance_repo: Arc<dyn InstanceRepository<Error = AppError>>,
    settings_repo: Arc<dyn SettingsRepository<Error = AppError>>,
}

impl_new!(LocalFileResolver,
    config_repo: Arc<dyn ConfigurationRepository<Error = AppError>>,
    instance_repo: Arc<dyn InstanceRepository<Error = AppError>>,
    settings_repo: Arc<dyn SettingsRepository<Error = AppError>>);

#[async_trait]
impl FileResolver for LocalFileResolver {
    async fn resolve_file(
        &self,
        config_id: ConfigurationId,
        requested_path: &Path,
        // access_level: u16,
    ) -> AppResult<FileHandle> {
        let config = self.config_repo.get_config(config_id).await?;
        let root_path = self.settings_repo.get_instances_dir_path().await?;

        let instance = self.instance_repo.get_instance(config.instance_id).await?;
        let path = resolve_config_file(
            &root_path,
            instance.dir_name.as_ref(),
            config.dir_name.as_ref(),
            requested_path,
        )
        .await?;

        Ok(FileHandle::LocalV1(path))
    }
}

/// Путь к файлу конфигурации, который гарантированно лежит в её папке.
///
/// Сначала отсекаем `..` и абсолютные пути, затем сравниваем канонические
/// пути, чтобы наружу не вывела и символическая ссылка внутри папки. На любое
/// нарушение отвечаем 404: не подсказываем, что лежит на диске.
async fn resolve_config_file(
    root: &Path,
    instance_dir: &Path,
    config_dir: &Path,
    requested: &Path,
) -> AppResult<PathBuf> {
    let not_found = || AppError::NotFound("File not found".to_string());

    if ![instance_dir, config_dir, requested]
        .into_iter()
        .all(is_plain_relative)
    {
        return Err(not_found());
    }

    let base = tokio::fs::canonicalize(root.join(instance_dir).join(config_dir))
        .await
        .map_err(|_| not_found())?;
    let path = tokio::fs::canonicalize(base.join(requested))
        .await
        .map_err(|_| not_found())?;

    let is_file = tokio::fs::metadata(&path)
        .await
        .map_err(|_| not_found())?
        .is_file();

    if !is_file || !path.starts_with(&base) {
        return Err(not_found());
    }

    Ok(path)
}

/// Непустой относительный путь только из обычных имён.
fn is_plain_relative(path: &Path) -> bool {
    path.components().next().is_some()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serves_only_files_inside_configuration_dir() {
        let root = std::env::temp_dir().join(format!("rumary-files-{}", uuid::Uuid::new_v4()));
        let config = root.join("smp/low");
        std::fs::create_dir_all(config.join("mods")).unwrap();
        std::fs::write(config.join("mods/a.jar"), "ok").unwrap();
        std::fs::write(root.join("secret"), "secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("secret"), config.join("link")).unwrap();

        let resolve = async |instance: &str, dir: &str, file: &str| {
            resolve_config_file(&root, instance.as_ref(), dir.as_ref(), file.as_ref()).await
        };

        assert!(resolve("smp", "low", "mods/a.jar").await.is_ok());

        let absolute = root.join("secret");
        for file in ["../../secret", "mods/../../../secret", absolute.to_str().unwrap(), "link", "mods", ""] {
            assert!(
                matches!(resolve("smp", "low", file).await, Err(AppError::NotFound(_))),
                "{file:?} must be rejected"
            );
        }
        // dir_name из БД тоже не должен выводить наружу
        assert!(resolve("smp", "..", "low/mods/a.jar").await.is_err());
        assert!(resolve("..", "low", "secret").await.is_err());

        std::fs::remove_dir_all(&root).unwrap();
    }
}
