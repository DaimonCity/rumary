use crate::error::{AppError, AppResult};
use crate::repo::repository::{LauncherRelease, LauncherReleaseRepository, NewLauncherRelease};
use crate::service::file::FileService;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Response, header};
use rumary_dto::domain::api::value_object::file::{BuildPath, FileHash};
use rumary_dto::domain::api::value_object::user::UserId;
use rumary_dto::dto::api::launcher::{
    LauncherReleaseResponse, PublishLauncherQuery, parse_release_version,
};
use std::cmp::Reverse;
use std::sync::Arc;
use tokio::io::AsyncRead;

/// Выпуски лаунчера. Подпись сервер не проверяет: ключ знает только сам
/// лаунчер, поэтому взломанный сервер не сможет подсунуть ему свой файл.
pub struct LauncherService {
    repo: Arc<dyn LauncherReleaseRepository<Error = AppError>>,
    files: Arc<FileService>,
}

impl LauncherService {
    pub fn new(
        repo: Arc<dyn LauncherReleaseRepository<Error = AppError>>,
        files: Arc<FileService>,
    ) -> Self {
        Self { repo, files }
    }

    /// Новые версии первыми.
    pub async fn list(&self) -> AppResult<Vec<LauncherReleaseResponse>> {
        let mut releases = self.repo.list_releases().await?;
        releases.sort_by_cached_key(|release| {
            (Reverse(parse_release_version(&release.version)), release.platform.clone())
        });
        Ok(releases.into_iter().map(into_response).collect())
    }

    async fn find(&self, platform: &str, version: &str) -> AppResult<LauncherRelease> {
        self.repo
            .list_releases()
            .await?
            .into_iter()
            .find(|release| release.platform == platform && release.version == version)
            .ok_or_else(|| AppError::NotFound("launcher release".to_string()))
    }

    pub async fn publish(
        &self,
        platform: String,
        version: &str,
        query: PublishLauncherQuery,
        content: impl AsyncRead + Unpin + Send,
        author: UserId,
    ) -> AppResult<LauncherReleaseResponse> {
        let invalid = |what: &str| AppError::Validation(format!("invalid {what}"));
        let version = parse_release_version(version)
            .ok_or_else(|| invalid("launcher version, expected X.Y.Z"))?;
        if !is_platform(&platform) {
            return Err(invalid("platform, expected for example windows-x86_64"));
        }
        // Имя попадает в заголовок ответа.
        if !is_file_name(&query.file_name) {
            return Err(invalid("file name"));
        }
        if query.signature.len() != 128 || !query.signature.bytes().all(is_lower_hex) {
            return Err(invalid("signature"));
        }
        let sha256 = FileHash::try_from(query.sha256)?;
        let name = BuildPath::try_from(query.file_name.clone())?;

        let (file, _) = self.files.store(name, content, author).await?;
        if file.sha256 != sha256 {
            return Err(AppError::Validation("file does not match its sha256".to_string()));
        }
        let version_text = version.to_string();
        self.repo
            .save_release(NewLauncherRelease {
                platform: platform.clone(),
                version,
                file_name: query.file_name,
                sha256,
                signature: query.signature,
            })
            .await?;
        self.find(&platform, &version_text).await.map(into_response)
    }

    /// Файл остаётся в хранилище, его можно удалить на странице файлов.
    pub async fn delete(&self, platform: &str, version: &str) -> AppResult<()> {
        self.repo.delete_release(platform, version).await
    }

    pub async fn download(
        &self,
        platform: &str,
        version: &str,
        headers: &HeaderMap,
    ) -> AppResult<Response<Body>> {
        let release = self.find(platform, version).await?;
        let sha256 = FileHash::try_from(release.sha256)?;
        // Выпуск можно удалить и опубликовать заново, поэтому кэш сверяет ETag.
        let mut response =
            self.files.stream(&sha256, release.size, headers, "public, no-cache").await?;
        let disposition = format!("attachment; filename=\"{}\"", release.file_name);
        let disposition = HeaderValue::from_str(&disposition)
            .map_err(|err| AppError::Internal(format!("launcher file name: {err}")))?;
        response.headers_mut().insert(header::CONTENT_DISPOSITION, disposition);
        Ok(response)
    }
}

fn into_response(release: LauncherRelease) -> LauncherReleaseResponse {
    LauncherReleaseResponse {
        url: format!("/api/v1/launcher/releases/{}/{}", release.platform, release.version),
        platform: release.platform,
        version: release.version,
        file_name: release.file_name,
        sha256: release.sha256,
        size: release.size,
        signature: release.signature,
        created_at: release.created_at,
    }
}

fn is_lower_hex(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

fn is_platform(value: &str) -> bool {
    let is_part = |part: &str| {
        !part.is_empty()
            && part.len() <= 32
            && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    value.split_once('-').is_some_and(|(os, arch)| is_part(os) && is_part(arch))
}

fn is_file_name(value: &str) -> bool {
    value.len() <= 128
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}
