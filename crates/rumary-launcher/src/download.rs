use crate::app::AppState;
use crate::launch::JarFile;
use crate::layout;
use crate::result::UtilResult;
use crate::util;
use crate::util::HashAlgo;
use crate::validation::ValidationService;
use reqwest::{IntoUrl, StatusCode};
use reqwest_middleware::ClientWithMiddleware;
use rumary_dto::domain::launcher::ChosenVersion;
use rumary_dto::domain::launcher::state::OsType;
use rumary_dto::mojang::dto::response::{AssetJson, VersionJson, VersionManifest};
use sha1::{Digest, Sha1};
use std::collections::HashSet;
use std::path::Path;
use tokio::fs;
use tokio::sync::Mutex;
use tokio::task::JoinSet;

pub const MANIFEST_URL: &str = "https://launchermeta.mojang.com/mc/game/version_manifest.json";
const RESOURCES_URL: &str = "https://resources.download.minecraft.net";

/// Ассеты и библиотеки общие для всех версий, поэтому загрузки идут по очереди:
/// две сразу писали бы в один и тот же временный файл.
pub static SHARED_FILES: Mutex<()> = Mutex::const_new(());

impl AppState {
    pub fn download_manifest(&self) {
        let tx = self.channels.manifest.0.clone();
        let reqwest_client = self.reqwest_client.clone();

        self.rt.spawn(async move {
            if let Ok(response) = util::get_response(&reqwest_client, MANIFEST_URL).await
                && let Ok(manifest) = response.json::<VersionManifest>().await
            {
                let _ = tx.send(manifest);
            }
        });
    }

    pub fn download_minecraft_version(&mut self, version_json: VersionJson) {
        self.status = util::t(&self.translator, "downloading_version");
        let tx = self.channels.status.0.clone();
        let client = self.reqwest_client.clone();
        let root_path = self.config.root_path.clone();
        let os = self.os;

        self.rt.spawn(async move {
            let id = version_json.id.clone();
            let status = match download_version(&client, version_json, &root_path, os).await {
                Ok(()) => "Version downloaded!".to_string(),
                Err(err) => format!("Minecraft {id}: {err}"),
            };
            let _ = tx.send(status);
        });
    }

    pub fn fetch_download_version_json(&self, version: ChosenVersion) {
        let tx = self.channels.minecraft.0.clone();
        let client = self.reqwest_client.clone();

        let f = async move {
            let response = client.get(&version.url).send().await;

            if let Ok(response) = response
                && let Ok(version_json) = response.json::<VersionJson>().await
            {
                let _ = tx.send(version_json);
            }
        };

        self.rt.spawn(f);
    }
}

pub async fn get_version_json<U: IntoUrl>(
    client: &ClientWithMiddleware,
    url: U,
) -> UtilResult<VersionJson> {
    let response = util::get_response(client, url).await?;
    let version_json: VersionJson = response.json().await?;
    Ok(version_json)
}

pub async fn get_assets_json<U: IntoUrl>(
    client: &ClientWithMiddleware,
    url: U,
) -> UtilResult<AssetJson> {
    let response = util::get_response(client, url).await?;
    let assets_json: AssetJson = response.json().await?;
    Ok(assets_json)
}

async fn download_version(
    client: &ClientWithMiddleware,
    version_json: VersionJson,
    root_path: &str,
    os: OsType,
) -> UtilResult<()> {
    let _guard = SHARED_FILES.lock().await;
    layout::migrate(Path::new(root_path)).await;
    let service = ValidationService::for_version(client, version_json, root_path, os).await?;
    service.validate_version().await?;
    let path = util::version_json_path(root_path, &service.version_json.id);
    util::save_serde(path, service.version_json.clone()).await
}

/// Скачивает недостающие и повреждённые библиотеки в `dir`.
pub async fn fetch_jars(
    client: &ClientWithMiddleware,
    dir: &Path,
    jars: &[JarFile],
) -> UtilResult<()> {
    let mut set = JoinSet::new();
    for jar in jars {
        let (client, path, jar) = (client.clone(), dir.join(&jar.path), jar.clone());
        set.spawn(async move { fetch_verified(&client, &path, &jar.url, jar.sha1.as_deref()).await });
        if set.len() > 20
            && let Some(res) = set.join_next().await
        {
            res??;
        }
    }
    while let Some(res) = set.join_next().await {
        res??;
    }
    Ok(())
}

/// Скачивает файл, если его ещё нет или хеш не совпал.
pub async fn fetch_verified(
    client: &ClientWithMiddleware,
    path: &Path,
    url: &str,
    sha1: Option<&str>,
) -> UtilResult<()> {
    let is_ready = match sha1 {
        Some(sha1) => util::verify_file_hash(path, sha1, HashAlgo::Sha1).await?,
        None => path.is_file(),
    };
    if is_ready {
        return Ok(());
    }
    download_verified(client, path, url, sha1).await
}

/// Файл появляется под своим именем только целым и с верным хешем.
pub async fn download_verified(
    client: &ClientWithMiddleware,
    path: &Path,
    url: &str,
    sha1: Option<&str>,
) -> UtilResult<()> {
    if url.is_empty() {
        return Err(format!("{} is missing or corrupted", path.display()).into());
    }
    let bytes = util::download_file(client, url).await?;
    if let Some(sha1) = sha1
        && !hex::encode(Sha1::digest(&bytes)).eq_ignore_ascii_case(sha1)
    {
        return Err(format!("{url}: SHA-1 does not match").into());
    }
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    util::save_file(&part, &bytes).await?;
    fs::rename(&part, path).await?;
    Ok(())
}

/// Хеш, который репозиторий Maven хранит рядом с файлом. `None` — его не публиковали.
pub async fn published_sha1(
    client: &ClientWithMiddleware,
    url: &str,
) -> UtilResult<Option<String>> {
    let response = client.get(format!("{url}.sha1")).send().await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let text = response.error_for_status()?.text().await?;
    let sha1 = text.split_whitespace().next().unwrap_or_default();
    if sha1.len() != 40 || hex::decode(sha1).is_err() {
        return Err(format!("{url}.sha1: invalid hash").into());
    }
    Ok(Some(sha1.to_string()))
}

/// Скачивает в `dir` недостающие и повреждённые ассеты.
pub async fn fetch_assets(
    client: &ClientWithMiddleware,
    dir: &Path,
    assets: &AssetJson,
) -> UtilResult<()> {
    // Одинаковые файлы под разными именами скачиваем один раз.
    let hashes: HashSet<&str> = assets.objects.values().map(|asset| asset.hash.as_str()).collect();
    let mut set = JoinSet::new();
    for hash in hashes {
        let prefix = hash.get(..2).ok_or("invalid asset hash")?;
        let path = dir.join(prefix).join(hash);
        let url = format!("{RESOURCES_URL}/{prefix}/{hash}");
        let (client, hash) = (client.clone(), hash.to_string());
        set.spawn(async move { fetch_verified(&client, &path, &url, Some(&hash)).await });
        if set.len() > 50
            && let Some(res) = set.join_next().await
        {
            res??;
        }
    }
    while let Some(res) = set.join_next().await {
        res??;
    }
    Ok(())
}
