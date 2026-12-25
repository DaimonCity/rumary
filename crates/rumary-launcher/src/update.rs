//! Обновление самого лаунчера. Серверу здесь не доверяем: выпуск принимается,
//! только если он подписан ключом, с которым лаунчер собран.

use crate::distribution::{LAUNCHER_ID, UPDATE_KEY, UPDATE_URL, VERSION};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use reqwest_middleware::ClientWithMiddleware;
use rumary_dto::dto::api::launcher::{
    LauncherReleaseResponse, parse_release_version, release_message,
};
use semver::Version;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

/// Передаётся перезапущенному лаунчеру. Если в выпуске лежит не та версия,
/// что заявлена, без этого он обновлялся бы по кругу.
const UPDATED_TO: &str = "RUMARY_UPDATED_TO";

pub struct Channel {
    pub url: String,
    pub launcher_id: String,
    pub key: Vec<u8>,
    pub platform: String,
    pub version: Version,
}

pub enum UpdateEvent {
    Downloading { version: Version, percent: u64 },
    /// Файл уже заменён, осталось перезапуститься.
    Installed { version: Version, exe: PathBuf },
    Failed(String),
}

#[derive(Debug)]
pub enum UpdateError {
    /// Не удалось узнать о выпусках: сервер недоступен или ещё старый.
    Check(String),
    Install(String),
}

impl Channel {
    /// `None` — лаунчер собран без ключа обновлений.
    pub fn built_in() -> Option<Self> {
        if UPDATE_KEY.is_empty() {
            return None;
        }
        Some(Self {
            url: UPDATE_URL.trim_end_matches('/').to_string(),
            launcher_id: LAUNCHER_ID.to_string(),
            key: hex::decode(UPDATE_KEY).ok()?,
            platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            version: parse_release_version(VERSION)?,
        })
    }

    /// Самый новый выпуск с верной подписью, если он новее текущей версии.
    pub async fn find_update(
        &self,
        client: &ClientWithMiddleware,
    ) -> Result<Option<(Version, LauncherReleaseResponse)>, UpdateError> {
        let request = async {
            let response = client.get(format!("{}/api/v1/launcher/releases", self.url)).send().await?;
            let releases = response.error_for_status()?.json::<Vec<LauncherReleaseResponse>>();
            Ok::<_, reqwest_middleware::Error>(releases.await?)
        };
        let releases = request.await.map_err(|err| UpdateError::Check(err.to_string()))?;
        let newer = releases
            .into_iter()
            .filter(|release| release.platform == self.platform)
            .filter_map(|release| Some((parse_release_version(&release.version)?, release)))
            .filter(|(version, _)| *version > self.version)
            .filter(|(version, release)| {
                let valid = self.is_signed(version, release);
                if !valid {
                    eprintln!("launcher release {version} has a wrong signature");
                }
                valid
            });
        Ok(newer.max_by(|(left, _), (right, _)| left.cmp(right)))
    }

    fn is_signed(&self, version: &Version, release: &LauncherReleaseResponse) -> bool {
        let (Ok(size), Ok(signature)) =
            (u64::try_from(release.size), hex::decode(&release.signature))
        else {
            return false;
        };
        let message =
            release_message(&self.launcher_id, &self.platform, version, size, &release.sha256);
        UnparsedPublicKey::new(&ED25519, &self.key).verify(message.as_bytes(), &signature).is_ok()
    }

    /// Скачивает выпуск рядом с `exe` и ставит на его место.
    pub async fn install(
        &self,
        client: &ClientWithMiddleware,
        release: &LauncherReleaseResponse,
        exe: &Path,
        on_progress: impl FnMut(u64),
    ) -> Result<(), UpdateError> {
        self.download_and_replace(client, release, exe, on_progress)
            .await
            .map_err(|err| UpdateError::Install(err.to_string()))
    }

    async fn download_and_replace(
        &self,
        client: &ClientWithMiddleware,
        release: &LauncherReleaseResponse,
        exe: &Path,
        mut on_progress: impl FnMut(u64),
    ) -> crate::result::UtilResult<()> {
        // Адрес собираем сами: `url` из ответа не подписан.
        let url = format!(
            "{}/api/v1/launcher/releases/{}/{}",
            self.url, release.platform, release.version
        );
        // Та же папка: иначе замену нельзя сделать одним переименованием.
        // Если писать в неё нельзя, узнаем об этом до загрузки.
        let temp = TempFile(with_suffix(exe, &format!(".{}.new", Uuid::new_v4().simple())));
        let mut file = tokio::fs::File::create_new(&temp.0).await?;

        let mut response = client.get(url).send().await?.error_for_status()?;
        let expected = release.size.unsigned_abs();
        let (mut size, mut sha256, mut percent) = (0, Sha256::new(), None);
        while let Some(chunk) = response.chunk().await? {
            size += chunk.len() as u64;
            if size > expected {
                return Err("file is larger than expected".into());
            }
            sha256.update(&chunk);
            file.write_all(&chunk).await?;
            let current = size * 100 / expected;
            if percent != Some(current) {
                percent = Some(current);
                on_progress(current);
            }
        }
        if size != expected || hex::encode(sha256.finalize()) != release.sha256 {
            return Err("file was corrupted during download".into());
        }
        file.sync_all().await?;
        drop(file);
        std::fs::set_permissions(&temp.0, std::fs::metadata(exe)?.permissions())?;
        replace(&temp.0, exe)?;
        Ok(())
    }
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

#[cfg(not(windows))]
fn replace(new: &Path, exe: &Path) -> io::Result<()> {
    std::fs::rename(new, exe)
}

/// Запущенный файл в Windows нельзя перезаписать, но можно переименовать.
#[cfg(windows)]
fn replace(new: &Path, exe: &Path) -> io::Result<()> {
    let old = with_suffix(exe, ".old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old)?;
    std::fs::rename(new, exe).inspect_err(|_| {
        let _ = std::fs::rename(&old, exe);
    })
}

/// Проверяет и ставит обновление, о ходе сообщает через `send`.
pub async fn run(client: ClientWithMiddleware, channel: Channel, send: impl Fn(UpdateEvent)) {
    let result = async {
        // До замены файла: потом Linux покажет здесь путь к удалённому.
        let exe = std::env::current_exe().map_err(|err| UpdateError::Install(err.to_string()))?;
        #[cfg(windows)]
        let _ = std::fs::remove_file(with_suffix(&exe, ".old"));

        let Some((version, release)) = channel.find_update(&client).await? else {
            return Ok(());
        };
        if std::env::var(UPDATED_TO).is_ok_and(|updated| updated == version.to_string()) {
            return Err(UpdateError::Install(format!(
                "release {version} contains version {}",
                channel.version
            )));
        }
        send(UpdateEvent::Downloading { version: version.clone(), percent: 0 });
        let progress =
            |percent| send(UpdateEvent::Downloading { version: version.clone(), percent });
        channel.install(&client, &release, &exe, progress).await?;
        send(UpdateEvent::Installed { version, exe });
        Ok(())
    };
    match result.await {
        Ok(()) => {}
        // Играть это не мешает, а вход покажет ту же ошибку сети сам.
        Err(UpdateError::Check(err)) => eprintln!("failed to check for launcher updates: {err}"),
        Err(UpdateError::Install(err)) => send(UpdateEvent::Failed(err)),
    }
}

/// Запускает новую версию с теми же аргументами. Текущую закрывает вызывающий.
pub fn restart(exe: &Path, version: &Version) -> io::Result<()> {
    Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(UPDATED_TO, version.to_string())
        .spawn()
        .map(drop)
}

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;
