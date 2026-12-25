use crate::error::{AppError, AppResult};
use crate::repo::repository::{SettingsRepository, StorageRepository};
use axum::{
    body::Body,
    http::{HeaderMap, Response},
};
use http::{StatusCode, header};
use rumary_dto::domain::api::value_object::configuration::ConfigurationId;
use rumary_dto::domain::api::value_object::file::{BuildPath, FileHash};
use rumary_dto::domain::api::value_object::instance::InstanceId;
use rumary_dto::domain::api::value_object::user::UserId;
use rumary_dto::domain::api::{BuildFile, NewStoredFile, SetBuildFile, StoredFile};
use rumary_dto::dto::api::response::{ImportFailure, ImportFilesResponse};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::fs::{self, File};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

const OBJECTS_DIR: &str = "objects";
const IMPORT_DIR: &str = "import";
const TEMP_DIR: &str = "tmp";
const MAX_FILE_SIZE: u64 = 1024 * 1024 * 1024;
const CHUNK_SIZE: usize = 64 * 1024;
/// Файл, который менялся позже, могли ещё не докопировать в `import/`.
const IMPORT_SETTLE_TIME: Duration = Duration::from_secs(10);

/// Общее хранилище: содержимое лежит один раз в `objects/`, а состав сборок
/// хранит БД.
pub struct FileService {
    storage_repo: Arc<dyn StorageRepository<Error = AppError>>,
    settings_repo: Arc<dyn SettingsRepository<Error = AppError>>,
    /// Файл на диске и запись в БД меняются вместе, иначе удаление могло бы
    /// стереть содержимое, которое в этот момент загружают заново.
    commit_lock: Mutex<()>,
    import_lock: Mutex<()>,
}

/// Временный файл: удаляется при ошибке и при обрыве загрузки клиентом.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl FileService {
    pub fn new(
        storage_repo: Arc<dyn StorageRepository<Error = AppError>>,
        settings_repo: Arc<dyn SettingsRepository<Error = AppError>>,
    ) -> Self {
        Self {
            storage_repo,
            settings_repo,
            commit_lock: Mutex::new(()),
            import_lock: Mutex::new(()),
        }
    }

    async fn root(&self) -> AppResult<PathBuf> {
        match self.settings_repo.get_instances_dir_path().await {
            Err(AppError::NotFound(_)) => Err(AppError::Conflict(
                "storage directory is not set, choose it in settings".to_string(),
            )),
            result => result,
        }
    }

    /// Сохраняет содержимое и возвращает файл и признак, что он новый.
    pub async fn store(
        &self,
        name: BuildPath,
        content: impl AsyncRead + Unpin + Send,
        author: UserId,
    ) -> AppResult<(StoredFile, bool)> {
        let root = self.root().await?;
        self.store_in(&root, name, content, author).await
    }

    async fn store_in(
        &self,
        root: &Path,
        name: BuildPath,
        mut content: impl AsyncRead + Unpin + Send,
        author: UserId,
    ) -> AppResult<(StoredFile, bool)> {
        let temp_dir = root.join(TEMP_DIR);
        fs::create_dir_all(&temp_dir).await?;
        let temp = TempFile(temp_dir.join(Uuid::new_v4().to_string()));
        let mut file = File::create_new(&temp.0).await?;

        let (mut sha256, mut sha1) = (Sha256::new(), Sha1::new());
        let mut size = 0u64;
        let mut buffer = vec![0; CHUNK_SIZE];
        loop {
            let read = content.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            size += read as u64;
            if size > MAX_FILE_SIZE {
                return Err(AppError::Validation(format!(
                    "file is larger than {} MiB",
                    MAX_FILE_SIZE / 1024 / 1024
                )));
            }
            sha256.update(&buffer[..read]);
            sha1.update(&buffer[..read]);
            file.write_all(&buffer[..read]).await?;
        }
        file.sync_all().await?;
        drop(file);

        let hash = FileHash::try_from(hex::encode(sha256.finalize()))?;
        let object = object_path(root, &hash);
        if let Some(parent) = object.parent() {
            fs::create_dir_all(parent).await?;
        }

        let _guard = self.commit_lock.lock().await;
        // Сначала диск, потом БД: запись никогда не указывает на пустое место.
        // Если содержимое уже есть, rename заменит его таким же.
        fs::rename(&temp.0, &object).await?;
        let is_new = self
            .storage_repo
            .save_file(
                NewStoredFile {
                    sha256: hash.clone(),
                    sha1: hex::encode(sha1.finalize()),
                    size: size as i64,
                    name,
                },
                author,
            )
            .await?;
        Ok((self.storage_repo.get_file(&hash).await?, is_new))
    }

    /// Переносит в хранилище всё, что скопировали в `import/`.
    pub async fn import(&self, author: UserId) -> AppResult<ImportFilesResponse> {
        let _guard = self.import_lock.lock().await;
        let root = self.root().await?;
        let import_dir = root.join(IMPORT_DIR);
        fs::create_dir_all(&import_dir).await?;

        let mut report = ImportFilesResponse::default();
        for path in list_regular_files(&import_dir).await? {
            let name = path
                .strip_prefix(&import_dir)
                .unwrap_or(&path)
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            match self.import_file(&root, &path, &name, author).await {
                Ok(Some(true)) => report.added.push(name),
                Ok(Some(false)) => report.duplicates.push(name),
                Ok(None) => report.skipped.push(name),
                Err(err) => report.failed.push(ImportFailure { path: name, error: err.to_string() }),
            }
        }
        Ok(report)
    }

    /// `None` — файл ещё копируется.
    async fn import_file(
        &self,
        root: &Path,
        path: &Path,
        name: &str,
        author: UserId,
    ) -> AppResult<Option<bool>> {
        let name = BuildPath::try_from(name.to_string())?;
        let before = file_state(path).await?;
        if before.1.elapsed().is_ok_and(|age| age < IMPORT_SETTLE_TIME) {
            return Ok(None);
        }
        let (_, is_new) = self.store_in(root, name, File::open(path).await?, author).await?;
        // Исходник изменился во время чтения: оставляем его до следующего раза.
        if file_state(path).await? != before {
            return Ok(None);
        }
        fs::remove_file(path).await?;
        Ok(Some(is_new))
    }

    pub async fn list(&self) -> AppResult<Vec<StoredFile>> {
        self.storage_repo.list_files().await
    }

    pub async fn delete(&self, hash: &FileHash) -> AppResult<()> {
        let root = self.root().await?;
        let _guard = self.commit_lock.lock().await;
        self.storage_repo.delete_file(hash).await?;
        match fs::remove_file(object_path(&root, hash)).await {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
            _ => Ok(()),
        }
    }

    pub async fn instance_files(&self, id: InstanceId) -> AppResult<Vec<BuildFile>> {
        self.storage_repo.list_instance_files(id).await
    }

    pub async fn set_instance_files(
        &self,
        id: InstanceId,
        files: Vec<SetBuildFile>,
    ) -> AppResult<()> {
        self.storage_repo.set_instance_files(id, files).await
    }

    pub async fn remove_instance_file(&self, id: InstanceId, path: &BuildPath) -> AppResult<()> {
        self.storage_repo.remove_instance_file(id, path).await
    }

    pub async fn configuration_overrides(&self, id: ConfigurationId) -> AppResult<Vec<BuildFile>> {
        self.storage_repo.list_configuration_overrides(id).await
    }

    pub async fn set_configuration_files(
        &self,
        id: ConfigurationId,
        files: Vec<SetBuildFile>,
    ) -> AppResult<()> {
        self.storage_repo.set_configuration_files(id, files).await
    }

    pub async fn remove_configuration_file(
        &self,
        id: ConfigurationId,
        path: &BuildPath,
    ) -> AppResult<()> {
        self.storage_repo.remove_configuration_file(id, path).await
    }

    /// Итоговый состав конфигурации: общие файлы сборки с её отличиями.
    pub async fn resolve(&self, id: ConfigurationId) -> AppResult<Vec<BuildFile>> {
        self.storage_repo.resolve_configuration_files(id, None).await
    }

    pub async fn stream_file(
        &self,
        config_id: ConfigurationId,
        path: String,
        headers: &HeaderMap,
    ) -> AppResult<Response<Body>> {
        let not_found = || AppError::NotFound("File not found".to_string());
        let path = BuildPath::try_from(path).map_err(|_| not_found())?;
        let stored = self
            .storage_repo
            .resolve_configuration_files(config_id, Some(&path))
            .await?
            .into_iter()
            .find_map(|entry| entry.file)
            .ok_or_else(not_found)?;

        // По тому же пути может появиться новая версия мода, поэтому клиент
        // каждый раз сверяет ETag. Доступ зависит от прав: общий кэш запрещён.
        self.stream(&stored.sha256, stored.size, headers, "private, no-cache").await
    }

    /// Отдаёт содержимое по хешу. Права проверяет вызывающий код.
    pub async fn stream(
        &self,
        sha256: &FileHash,
        size: i64,
        headers: &HeaderMap,
        cache_control: &'static str,
    ) -> AppResult<Response<Body>> {
        let etag = format!("\"{}\"", sha256.as_str());
        let builder = Response::builder()
            .header(header::ETAG, &etag)
            .header(header::CACHE_CONTROL, cache_control);

        if headers
            .get(header::IF_NONE_MATCH)
            .is_some_and(|value| value.as_bytes() == etag.as_bytes())
        {
            return Ok(builder.status(StatusCode::NOT_MODIFIED).body(Body::empty())?);
        }

        let root = self.root().await?;
        let file = File::open(object_path(&root, sha256))
            .await
            .map_err(|err| {
                AppError::Internal(format!("file {} is unavailable: {err}", sha256.as_str()))
            })?;
        Ok(builder
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, size)
            .body(Body::from_stream(ReaderStream::with_capacity(file, CHUNK_SIZE)))?)
    }
}

/// Хеш проверен типом, поэтому путь не может выйти за пределы хранилища.
fn object_path(root: &Path, hash: &FileHash) -> PathBuf {
    let hash = hash.as_str();
    root.join(OBJECTS_DIR).join(&hash[..2]).join(hash)
}

/// Размер и время последнего изменения. SFTP-клиенты сохраняют исходный mtime,
/// поэтому на Unix учитываем и ctime.
async fn file_state(path: &Path) -> AppResult<(u64, SystemTime)> {
    let meta = fs::metadata(path).await?;
    let modified = meta.modified()?;
    #[cfg(unix)]
    let modified = {
        use std::os::unix::fs::MetadataExt;
        let changed = Duration::from_secs(meta.ctime().max(0) as u64);
        modified.max(SystemTime::UNIX_EPOCH + changed)
    };
    Ok((meta.len(), modified))
}

/// Обычные файлы папки со всеми подпапками. Символические ссылки пропускаем:
/// они могут вести за пределы хранилища.
async fn list_regular_files(dir: &Path) -> AppResult<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let mut entries = fs::read_dir(dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let kind = entry.file_type().await?;
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    Ok(files)
}
