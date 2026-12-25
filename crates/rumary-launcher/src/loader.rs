//! Профиль загрузчика модов: откуда его взять и какие файлы ему нужны.

use crate::download::{download_verified, fetch_jars, published_sha1};
use crate::launch::{JAVA, JarFile, maven_path};
use crate::layout::{self, Existing};
use crate::result::UtilResult;
use crate::util::{self, HashAlgo};
use reqwest_middleware::ClientWithMiddleware;
use rumary_dto::domain::api::Loader;
use rumary_dto::mojang::dto::response::{Argument, Arguments, LibraryDownloads};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::fs;
use tokio::process::Command;
use tokio::task;

const FABRIC_META: &str = "https://meta.fabricmc.net/v2/versions/loader";
const FORGE_MAVEN: &str = "https://maven.minecraftforge.net";
const NEOFORGE_MAVEN: &str = "https://maven.neoforged.net/releases";
/// Появляется последним, поэтому означает законченную установку.
pub const PROFILE_FILE: &str = "profile.json";
/// Временная папка установщика внутри папки загрузчика.
const INSTALL_DIR: &str = ".install";

/// Установленный загрузчик: всё, что он добавляет к запуску игры.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoaderProfile {
    pub main_class: String,
    pub jvm_args: Vec<Argument>,
    pub game_args: Vec<Argument>,
    pub libraries: Vec<JarFile>,
    /// Файлы установщика, которых нет в `libraries`: загрузчик ищет их сам,
    /// а скачать их заново неоткуда.
    #[serde(default)]
    pub installed_files: Vec<String>,
}

/// Профиль в формате лаунчера Mojang, его отдают все три загрузчика.
#[derive(Deserialize)]
struct RawProfile {
    #[serde(rename = "inheritsFrom")]
    inherits_from: String,
    #[serde(rename = "mainClass")]
    main_class: String,
    arguments: Option<Arguments>,
    libraries: Vec<RawLibrary>,
}

/// Fabric указывает репозиторий и хеш, Forge и NeoForge — готовую ссылку.
#[derive(Deserialize)]
struct RawLibrary {
    name: String,
    url: Option<String>,
    sha1: Option<String>,
    downloads: Option<LibraryDownloads>,
}

impl RawProfile {
    fn into_profile(self, minecraft: &str) -> Result<LoaderProfile, String> {
        if self.inherits_from != minecraft {
            return Err(format!("the loader is for Minecraft {}", self.inherits_from));
        }
        let arguments = self.arguments.ok_or("the loader is too old")?;
        let libraries = self.libraries.into_iter().map(RawLibrary::into_jar);
        Ok(LoaderProfile {
            main_class: self.main_class,
            jvm_args: arguments.jvm.unwrap_or_default(),
            game_args: arguments.game.unwrap_or_default(),
            libraries: libraries.collect::<Result<_, _>>()?,
            installed_files: Vec::new(),
        })
    }
}

impl RawLibrary {
    fn into_jar(self) -> Result<JarFile, String> {
        let maven_path = maven_path(&self.name);
        let missing = || format!("no download for {}", self.name);
        if let Some(file) = self.downloads.and_then(|downloads| downloads.artifact) {
            let path = file.path.or(maven_path).ok_or_else(missing)?;
            return JarFile::new(&self.name, path, file.url, Some(file.sha1));
        }
        let (path, base) = maven_path.zip(self.url).ok_or_else(missing)?;
        let url = format!("{}/{path}", base.trim_end_matches('/'));
        JarFile::new(&self.name, path, url, self.sha1)
    }
}

/// Имя для папки и для сообщений игроку.
pub fn title(loader: &Loader) -> String {
    let name = String::from(loader.clone());
    match loader.get_version() {
        Some(version) => format!("{name}-{}", String::from(version)),
        None => name,
    }
}

/// Здесь только профиль загрузчика, его библиотеки лежат в общей папке.
pub fn loader_dir(root: &Path, minecraft: &str, loader: &Loader) -> PathBuf {
    root.join("loaders").join(minecraft).join(title(loader))
}

/// Проверяет установленный загрузчик и докачивает библиотеки, а если его нет — ставит.
/// `on_install` вызывается перед установкой: у Forge она длится около минуты.
pub async fn prepare(
    client: &ClientWithMiddleware,
    dir: &Path,
    libraries: &Path,
    minecraft: &str,
    loader: &Loader,
    on_install: impl FnOnce(),
) -> UtilResult<Option<LoaderProfile>> {
    let Some(version) = loader.get_version().map(String::from) else {
        return Ok(None);
    };
    let profile_path = dir.join(PROFILE_FILE);
    if let Ok(profile) = util::read_json::<_, LoaderProfile>(&profile_path).await
        && has_generated_files(libraries, &profile).await
    {
        // Сбой сети здесь — ошибка, а не повод удалять установленный загрузчик.
        fetch_jars(client, libraries, &profile.libraries).await?;
        return Ok(Some(profile));
    }

    on_install();
    let profile = match loader {
        Loader::Vanilla => return Ok(None),
        Loader::Fabric(_) => {
            let url = format!("{FABRIC_META}/{minecraft}/{version}/profile/json");
            fabric_profile(client, &url, minecraft).await?
        }
        Loader::Forge(_) | Loader::NeoForge(_) => {
            let url = installer_url(loader, minecraft, &version);
            install_forge(client, &url, dir, libraries, minecraft).await?
        }
    };
    fetch_jars(client, libraries, &profile.libraries).await?;
    util::save_serde(&profile_path, Arc::new(profile.clone())).await?;
    Ok(Some(profile))
}

/// Файлы без ссылки может восстановить только установщик.
async fn has_generated_files(libraries: &Path, profile: &LoaderProfile) -> bool {
    for jar in profile.libraries.iter().filter(|jar| jar.url.is_empty()) {
        let path = libraries.join(&jar.path);
        let is_valid = match &jar.sha1 {
            Some(sha1) => util::verify_file_hash(&path, sha1, HashAlgo::Sha1).await.unwrap_or(false),
            None => path.is_file(),
        };
        if !is_valid {
            return false;
        }
    }
    profile.installed_files.iter().all(|path| libraries.join(path).is_file())
}

async fn fabric_profile(
    client: &ClientWithMiddleware,
    url: &str,
    minecraft: &str,
) -> UtilResult<LoaderProfile> {
    let raw: RawProfile = util::get_response(client, url).await?.json().await?;
    let mut profile = raw.into_profile(minecraft)?;
    // У самого загрузчика и intermediary хеша в профиле нет, он лежит рядом с файлом.
    for jar in profile.libraries.iter_mut().filter(|jar| jar.sha1.is_none()) {
        jar.sha1 = published_sha1(client, &jar.url).await?;
    }
    Ok(profile)
}

fn installer_url(loader: &Loader, minecraft: &str, version: &str) -> String {
    let full = format!("{minecraft}-{version}");
    let name = match loader {
        // Для 1.20.1 NeoForge ещё выходил под именем и нумерацией Forge.
        Loader::NeoForge(_) if minecraft == "1.20.1" => format!("net.neoforged:forge:{full}"),
        Loader::NeoForge(_) => format!("net.neoforged:neoforge:{version}"),
        _ => format!("net.minecraftforge:forge:{full}"),
    };
    let maven = if matches!(loader, Loader::NeoForge(_)) { NEOFORGE_MAVEN } else { FORGE_MAVEN };
    let path = maven_path(&format!("{name}:installer")).unwrap_or_default();
    format!("{maven}/{path}")
}

/// Forge и NeoForge раздают не готовый клиент, а исправления к нему.
/// Применяет их официальный установщик, он же проверяет свои библиотеки.
async fn install_forge(
    client: &ClientWithMiddleware,
    url: &str,
    dir: &Path,
    libraries: &Path,
    minecraft: &str,
) -> UtilResult<LoaderProfile> {
    // Установщик кладёт рядом и копию игры, поэтому работает во временной папке.
    let dir = &dir.join(INSTALL_DIR);
    // Остатки прерванной установки установщик мог бы принять за готовые файлы.
    if fs::try_exists(dir).await? {
        fs::remove_dir_all(dir).await?;
    }
    fs::create_dir_all(dir).await?;
    let installer = dir.join("installer.jar");
    let sha1 = published_sha1(client, url).await?;
    download_verified(client, &installer, url, sha1.as_deref()).await?;
    // Без этого файла установщик считает, что лаунчера Mojang в папке нет.
    fs::write(dir.join("launcher_profiles.json"), r#"{"profiles":{}}"#).await?;

    let output = Command::new(JAVA)
        .current_dir(dir)
        .arg("-Djava.awt.headless=true")
        .arg("-jar")
        .arg(&installer)
        .arg("--installClient")
        .arg(dir)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|err| format!("{JAVA}: {err}"))?;
    if !output.status.success() {
        let log = [output.stdout, output.stderr].concat();
        let log = String::from_utf8_lossy(&log);
        eprintln!("{log}");
        let last = log.lines().rfind(|line| !line.trim().is_empty()).unwrap_or_default();
        return Err(format!("installer failed: {last}").into());
    }
    let mut profile = installed_profile(&dir.join("versions"), minecraft).await?;
    profile.installed_files = task::spawn_blocking({
        let (from, to) = (dir.join("libraries"), libraries.to_path_buf());
        let known = profile.libraries.clone();
        move || -> io::Result<_> {
            let files = layout::unlisted_files(&from, &known)?;
            layout::merge_dir(&from, &to, Existing::Replace)?;
            Ok(files)
        }
    })
    .await??;
    fs::remove_dir_all(dir).await?;
    Ok(profile)
}

/// Имя версии установщик выбирает сам, рядом может лежать и исходная версия игры.
async fn installed_profile(versions: &Path, minecraft: &str) -> UtilResult<LoaderProfile> {
    let mut entries = fs::read_dir(versions).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != minecraft {
            let json = entry.path().join(format!("{name}.json"));
            let raw: RawProfile = util::read_json(json).await?;
            return Ok(raw.into_profile(minecraft)?);
        }
    }
    Err("installer did not create a version".into())
}

#[cfg(test)]
#[path = "loader_tests.rs"]
mod tests;
