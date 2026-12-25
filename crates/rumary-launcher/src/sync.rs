use crate::api_client::{ApiClient, ApiError};
use rumary_dto::domain::api::value_object::file::{BuildPath, FileHash};
use rumary_dto::dto::api::response::{FileType, GetConfigurationResponse};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Display};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::task::{self, JoinSet};

const BUILDS_DIR: &str = "instances";
/// Файлы с сервера, общие для всех сборок: `files/ab/<sha256>`.
const STORE_DIR: &str = "files";
/// Внутри папки сборки, чтобы переименование не пересекало границу дисков.
const STAGING_DIR: &str = ".rumary-sync";
const PARALLEL_DOWNLOADS: usize = 8;
const DOWNLOAD_ATTEMPTS: u32 = 3;

#[derive(Debug)]
pub enum SyncError {
    /// Путь выходит за папку сборки или ведёт через символическую ссылку.
    DangerousPath(String),
    /// Описание файла в ответе сервера неверно.
    InvalidFile(String),
    /// Содержимое не совпало с SHA-256 из списка.
    Corrupted(String),
    Download { path: String, error: ApiError },
    Io { path: PathBuf, error: io::Error },
    Interrupted(String),
}

impl Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DangerousPath(path) => write!(f, "dangerous path: {path:?}"),
            Self::InvalidFile(path) => write!(f, "invalid file description: {path:?}"),
            Self::Corrupted(path) => write!(f, "downloaded file is corrupted: {path}"),
            Self::Download { path, error } => write!(f, "{path}: {error}"),
            Self::Io { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Interrupted(message) => write!(f, "sync interrupted: {message}"),
        }
    }
}

impl std::error::Error for SyncError {}

pub type SyncResult<T> = Result<T, SyncError>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub updated: usize,
    pub removed: usize,
}

struct BuildFile {
    path: BuildPath,
    sha256: FileHash,
    size: u64,
    required: bool,
    url: String,
}

/// Проверенный список: дальше по коду идут только пути внутри сборки.
struct Manifest {
    files: Vec<BuildFile>,
    hard_dirs: Vec<BuildPath>,
    soft_dirs: Vec<BuildPath>,
}

impl Manifest {
    fn new(configuration: GetConfigurationResponse) -> SyncResult<Self> {
        let files = configuration
            .files
            .into_iter()
            .map(|(path, file)| {
                let path = parse_path(path)?;
                let invalid = || SyncError::InvalidFile(path.as_str().to_string());
                Ok(BuildFile {
                    sha256: FileHash::try_from(file.sha256).map_err(|_| invalid())?,
                    size: u64::try_from(file.size).map_err(|_| invalid())?,
                    required: file.file_type == FileType::Required,
                    url: file.url,
                    path,
                })
            })
            .collect::<SyncResult<_>>()?;
        let parse_dirs =
            |dirs: Vec<String>| dirs.into_iter().map(parse_path).collect::<SyncResult<Vec<_>>>();
        Ok(Self {
            files,
            hard_dirs: parse_dirs(configuration.hard_dirs)?,
            soft_dirs: parse_dirs(configuration.soft_dirs)?,
        })
    }
}

fn parse_path(path: String) -> SyncResult<BuildPath> {
    let is_staging = path
        .split('/')
        .next()
        .is_some_and(|dir| dir.eq_ignore_ascii_case(STAGING_DIR));
    if is_staging {
        return Err(SyncError::DangerousPath(path));
    }
    BuildPath::try_from(path.clone()).map_err(|_| SyncError::DangerousPath(path))
}

/// Папка сборки. Имена приходят от сервера и должны быть одним сегментом пути.
pub fn build_dir(
    root: impl AsRef<Path>,
    instance_dir: &str,
    configuration_dir: &str,
) -> SyncResult<PathBuf> {
    let mut dir = root.as_ref().join(BUILDS_DIR);
    for name in [instance_dir, configuration_dir] {
        if name.contains('/') || BuildPath::try_from(name.to_string()).is_err() {
            return Err(SyncError::DangerousPath(name.to_string()));
        }
        dir.push(name);
    }
    Ok(dir)
}

pub fn store_dir(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join(STORE_DIR)
}

fn stored_path(store: &Path, sha256: &FileHash) -> PathBuf {
    let hash = sha256.as_str();
    store.join(&hash[..2]).join(hash)
}

/// Приводит папку сборки к списку из `configuration`. Файлы берёт из `store`,
/// а недостающие туда скачивает. Пока все файлы не готовы и не проверены,
/// сборка не меняется. `progress` получает число готовых файлов и их общее число.
pub async fn sync(
    api: &ApiClient,
    configuration: GetConfigurationResponse,
    build_dir: PathBuf,
    store: PathBuf,
    progress: impl Fn(usize, usize),
) -> SyncResult<SyncReport> {
    let manifest = Arc::new(Manifest::new(configuration)?);

    let (outdated, staging) = blocking({
        let (manifest, build_dir) = (manifest.clone(), build_dir.clone());
        move || prepare(&manifest, &build_dir)
    })
    .await?;

    // Одинаковое содержимое по разным путям скачиваем один раз.
    let mut downloads: HashMap<&FileHash, usize> = HashMap::new();
    for &index in &outdated {
        downloads.entry(&manifest.files[index].sha256).or_insert(index);
    }
    let total = downloads.len();
    let mut done = 0;
    progress(done, total);

    let mut tasks = JoinSet::new();
    for index in downloads.into_values() {
        if tasks.len() >= PARALLEL_DOWNLOADS {
            join_download(&mut tasks).await?;
            done += 1;
            progress(done, total);
        }
        let (api, manifest, store) = (api.clone(), manifest.clone(), store.clone());
        tasks.spawn(async move { download(&api, &manifest.files[index], &store).await });
    }
    while !tasks.is_empty() {
        join_download(&mut tasks).await?;
        done += 1;
        progress(done, total);
    }

    blocking(move || apply(&manifest, &outdated, &build_dir, &staging, &store)).await
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> SyncResult<T> + Send + 'static,
) -> SyncResult<T> {
    task::spawn_blocking(work)
        .await
        .map_err(|err| SyncError::Interrupted(err.to_string()))?
}

async fn join_download(tasks: &mut JoinSet<SyncResult<()>>) -> SyncResult<()> {
    match tasks.join_next().await {
        Some(Ok(result)) => result,
        Some(Err(err)) => Err(SyncError::Interrupted(err.to_string())),
        None => Ok(()),
    }
}

/// Номера файлов, которые нужно заменить, и временная папка внутри сборки.
fn prepare(manifest: &Manifest, build_dir: &Path) -> SyncResult<(Vec<usize>, PathBuf)> {
    for dir in &manifest.hard_dirs {
        resolve_dir(build_dir, dir.as_str())?;
    }

    let mut outdated = Vec::new();
    for (index, file) in manifest.files.iter().enumerate() {
        let target = resolve(build_dir, file.path.as_str())?;
        let is_outdated = match fs::symlink_metadata(&target) {
            Ok(_) => !has_content(&target, &file.sha256, file.size)?,
            // Необязательный файл, которого у игрока нет, не навязываем.
            Err(err) if err.kind() == io::ErrorKind::NotFound => file.required,
            Err(err) => return Err(io_error(&target)(err)),
        };
        if is_outdated {
            outdated.push(index);
        }
    }

    let staging = resolve_dir(build_dir, STAGING_DIR)?;
    fs::create_dir_all(&staging).map_err(io_error(&staging))?;
    Ok((outdated, staging))
}

/// Удаляет лишнее из строгих папок и ставит файлы из хранилища на место.
fn apply(
    manifest: &Manifest,
    outdated: &[usize],
    build_dir: &Path,
    staging: &Path,
    store: &Path,
) -> SyncResult<SyncReport> {
    let keys = |paths: &[BuildPath]| paths.iter().map(|path| path_key(path.as_str())).collect();
    let soft_dirs: HashSet<String> = keys(&manifest.soft_dirs);
    let files: HashSet<String> =
        manifest.files.iter().map(|file| path_key(file.path.as_str())).collect();

    let mut report = SyncReport::default();
    for dir in &manifest.hard_dirs {
        if !soft_dirs.contains(&path_key(dir.as_str())) {
            let path = resolve_dir(build_dir, dir.as_str())?;
            report.removed += remove_extra(&path, dir.as_str(), &files, &soft_dirs)?;
        }
    }

    let ready = staging.join("ready");
    for &index in outdated {
        let file = &manifest.files[index];
        place(&stored_path(store, &file.sha256), &ready, is_linkable(&file.path))?;
        // Пока шла загрузка, папку могли подменить ссылкой: проверяем ещё раз.
        let target = resolve(build_dir, file.path.as_str())?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(io_error(parent))?;
        }
        fs::rename(&ready, &target).map_err(io_error(&target))?;
        report.updated += 1;
    }

    let outdated: HashSet<usize> = outdated.iter().copied().collect();
    for (index, file) in manifest.files.iter().enumerate() {
        if !outdated.contains(&index) && is_linkable(&file.path) {
            // Не вышло — останется отдельная копия, сборке это не мешает.
            let _ = share_existing(file, build_dir, &stored_path(store, &file.sha256), &ready);
        }
    }

    // Сборка уже готова, а остатки уберёт следующая синхронизация.
    let _ = fs::remove_dir_all(staging);
    Ok(report)
}

/// Моды и наборы ресурсов игра только читает, поэтому сборки могут делить один
/// файл. Настройки она правит на месте: общая правка испортила бы другие сборки.
fn is_linkable(path: &BuildPath) -> bool {
    let extension = Path::new(path.as_str()).extension().unwrap_or_default();
    ["jar", "zip"].iter().any(|known| extension.eq_ignore_ascii_case(known))
}

/// Кладёт файл из хранилища в `ready`: жёсткой ссылкой, а если нельзя — копией.
fn place(stored: &Path, ready: &Path, link: bool) -> SyncResult<()> {
    // Остаток прерванной синхронизации может быть ссылкой на другой общий файл.
    match fs::remove_file(ready) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(io_error(ready)(err)),
        _ => {}
    }
    if !link || fs::hard_link(stored, ready).is_err() {
        fs::copy(stored, ready).map_err(io_error(stored))?;
    }
    Ok(())
}

/// Делает верный файл сборки общим: отдаёт его в хранилище, а если такой там уже
/// есть, заменяет копию ссылкой.
fn share_existing(
    file: &BuildFile,
    build_dir: &Path,
    stored: &Path,
    ready: &Path,
) -> SyncResult<()> {
    let target = resolve(build_dir, file.path.as_str())?;
    if !target.is_file() {
        return Ok(());
    }
    if !stored.exists() {
        if let Some(parent) = stored.parent() {
            fs::create_dir_all(parent).map_err(io_error(parent))?;
        }
        return fs::hard_link(&target, stored).map_err(io_error(stored));
    }
    if same_file::is_same_file(&target, stored).map_err(io_error(&target))? {
        return Ok(());
    }
    // Где ссылок нет, копию менять не на что.
    let _ = fs::remove_file(ready);
    fs::hard_link(stored, ready).map_err(io_error(ready))?;
    if has_content(ready, &file.sha256, file.size)? {
        fs::rename(ready, &target).map_err(io_error(&target))?;
    }
    Ok(())
}

/// Путь внутри сборки. Символические ссылки среди родительских папок запрещены:
/// через них запись и удаление вышли бы наружу.
fn resolve(build_dir: &Path, path: &str) -> SyncResult<PathBuf> {
    let mut current = build_dir.to_path_buf();
    let mut segments = path.split('/').peekable();
    while let Some(segment) = segments.next() {
        current.push(segment);
        if segments.peek().is_none() {
            break;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(SyncError::DangerousPath(path.to_string())),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(io_error(&current)(err)),
        }
    }
    Ok(current)
}

/// Как `resolve`, но и сама папка не может быть ссылкой.
fn resolve_dir(build_dir: &Path, dir: &str) -> SyncResult<PathBuf> {
    let path = resolve(build_dir, dir)?;
    match fs::symlink_metadata(&path) {
        Ok(meta) if !meta.is_dir() => Err(SyncError::DangerousPath(dir.to_string())),
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(io_error(&path)(err)),
        _ => Ok(path),
    }
}

/// Удаляет файлы, которых нет в списке. По ссылкам не переходит, удаляет их сами.
fn remove_extra(
    dir: &Path,
    build_path: &str,
    files: &HashSet<String>,
    soft_dirs: &HashSet<String>,
) -> SyncResult<usize> {
    let entries = match fs::read_dir(dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        result => result.map_err(io_error(dir))?,
    };

    let mut removed = 0;
    for entry in entries {
        let entry = entry.map_err(io_error(dir))?;
        let path = entry.path();
        let build_path = format!("{build_path}/{}", entry.file_name().to_string_lossy());
        let key = path_key(&build_path);
        let kind = entry.file_type().map_err(io_error(&path))?;
        if kind.is_dir() {
            if !soft_dirs.contains(&key) {
                removed += remove_extra(&path, &build_path, files, soft_dirs)?;
                // Непустая папка не удалится, это и нужно.
                let _ = fs::remove_dir(&path);
            }
        } else if !files.contains(&key) {
            let result = match fs::remove_file(&path) {
                // На Windows ссылка на папку удаляется как папка.
                Err(_) if kind.is_symlink() => fs::remove_dir(&path),
                result => result,
            };
            result.map_err(io_error(&path))?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// На Windows и macOS `mods/A.jar` и `mods/a.jar` — один и тот же файл.
fn path_key(path: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        path.to_lowercase()
    } else {
        path.to_string()
    }
}

/// Обычный файл с нужным содержимым. Ссылка не подходит: её цель вне сборки.
fn has_content(path: &Path, sha256: &FileHash, size: u64) -> SyncResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == size => {}
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(io_error(path)(err)),
        _ => return Ok(false),
    }

    let mut content = fs::File::open(path).map_err(io_error(path))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = content.read(&mut buffer).map_err(io_error(path))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()) == sha256.as_str())
}

/// Скачивает проверенное содержимое в хранилище.
async fn download(api: &ApiClient, file: &BuildFile, store: &Path) -> SyncResult<()> {
    let stored = stored_path(store, &file.sha256);
    let mut attempt = 1;
    loop {
        match download_once(api, file, &stored).await {
            Err(
                SyncError::Corrupted(_)
                | SyncError::Download { error: ApiError::Network(_), .. },
            ) if attempt < DOWNLOAD_ATTEMPTS => attempt += 1,
            result => return result,
        }
    }
}

async fn download_once(api: &ApiClient, file: &BuildFile, stored: &Path) -> SyncResult<()> {
    let path = file.path.as_str();
    let download_error = |error| SyncError::Download { path: path.to_string(), error };

    // Мог остаться от другой сборки или прерванной синхронизации.
    let is_ready = blocking({
        let (stored, sha256, size) = (stored.to_path_buf(), file.sha256.clone(), file.size);
        move || has_content(&stored, &sha256, size)
    })
    .await?;
    if is_ready {
        return Ok(());
    }

    let mut response = api.get(&file.url).await.map_err(download_error)?;
    if let Some(parent) = stored.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(io_error(parent))?;
    }
    let part = stored.with_extension("part");
    let mut output = tokio::fs::File::create(&part).await.map_err(io_error(&part))?;
    let mut hasher = Sha256::new();
    let mut size = 0;
    while let Some(chunk) = response.chunk().await.map_err(|err| download_error(err.into()))? {
        size += chunk.len() as u64;
        // Не даём серверу заполнить диск сверх обещанного.
        if size > file.size {
            return Err(SyncError::Corrupted(path.to_string()));
        }
        hasher.update(&chunk);
        output.write_all(&chunk).await.map_err(io_error(&part))?;
    }
    output.flush().await.map_err(io_error(&part))?;
    drop(output);

    if size != file.size || hex::encode(hasher.finalize()) != file.sha256.as_str() {
        return Err(SyncError::Corrupted(path.to_string()));
    }
    tokio::fs::rename(&part, stored).await.map_err(io_error(stored))
}

fn io_error(path: &Path) -> impl Fn(io::Error) -> SyncError {
    let path = path.to_path_buf();
    move |error| SyncError::Io { path: path.clone(), error }
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
