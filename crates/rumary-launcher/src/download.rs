use crate::app::AppState;
use crate::launch::JarFile;
use crate::result::UtilResult;
use crate::util;
use crate::util::HashAlgo;
use reqwest::{IntoUrl, StatusCode};
use reqwest_middleware::ClientWithMiddleware;
use rumary_dto::domain::launcher::ChosenVersion;
use rumary_dto::mojang::dto::response::{AssetJson, Library, VersionJson, VersionManifest};
use sha1::{Digest, Sha1};
use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use tokio::fs;
use tokio::task::JoinSet;

pub const MANIFEST_URL: &str = "https://launchermeta.mojang.com/mc/game/version_manifest.json";
const RESOURCES_URL: &str = "https://resources.download.minecraft.net";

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

    pub fn download_minecraft_version(&mut self, version_json: Arc<VersionJson>) {
        let reqwest_client = self.reqwest_client.clone();

        self.status = util::t(&self.translator, "downloading_version");
        let tx = self.channels.status.0.clone();

        let root_path = self.config.root_path.clone();
        let Some(ver) = self.get_selected_version_name() else {
            return;
        };

        let libs_path = util::get_libraries_path(&root_path, &ver);
        drop(ver);

        self.rt.spawn(async move {
            let version_json_path = util::version_json_path(root_path.as_str(), &version_json.id);

            let libs = version_json.libraries.clone();

            let assets_task = download_assets(&reqwest_client, &root_path, &version_json);
            let libs_task = download_libs_task(&reqwest_client, libs_path, libs);
            let mc_task = download_minecraft_jar(&reqwest_client, &root_path, &version_json);
            // let version_json_save_task = util::save_json(version_json_path, version_json.clone());
            let version_json_save_task = util::save_serde(version_json_path, version_json.clone());

            let (mc_res, lib_res, assets_res, version_json_save_res) =
                tokio::join!(mc_task, libs_task, assets_task, version_json_save_task);

            if let Err(e) = mc_res {
                eprintln!("minecraft_task  error: {e}");
            }
            if let Err(e) = lib_res {
                eprintln!("libs_task  error: {e}");
            }
            if let Err(e) = assets_res {
                eprintln!("assets_task error: {e}");
            }

            if let Err(e) = version_json_save_res {
                eprintln!("version_json_save_task error: {e}");
            }

            let _ = tx.send("Version downloaded!".to_string());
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

async fn download_libs_task<P: AsRef<Path>>(
    client: &ClientWithMiddleware,
    root_lib_path: P,
    libs: Vec<Library>,
) -> UtilResult<()> {
    for lib in libs {
        let artifact = lib.downloads.unwrap().artifact.unwrap();
        let url = artifact.url;
        let lib_path = artifact.path.unwrap();
        let full_path = root_lib_path.as_ref().join(&lib_path);

        download_lib(client, &full_path, &url).await?;
    }
    println!("libs finished");

    Ok(())
}

pub async fn download_lib<U: IntoUrl, P: AsRef<Path>>(
    client: &ClientWithMiddleware,
    lib_path: P,
    url: U,
) -> UtilResult<()> {
    let bytes = util::download_file(client, url).await?;
    util::save_file(lib_path, &bytes).await?;

    Ok(())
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

pub async fn download_minecraft_jar<P: AsRef<Path>>(
    client: &ClientWithMiddleware,
    client_path: P,
    version_json: &VersionJson,
) -> UtilResult<()> {
    let client = client.clone();
    let url = version_json.downloads.client.url.clone();

    let local_path = client_path.as_ref().join("versions").join(&version_json.id);

    let mut set = JoinSet::new();

    set.spawn(async move {
        if !local_path.exists() {
            fs::create_dir_all(&local_path).await?;
        }
        let bytes = util::download_file(&client, url).await?;
        let file_path = local_path.join("client.jar");
        util::save_file(file_path, &bytes).await?;
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    });

    while let Some(res) = set.join_next().await {
        res??; // Распаковываем результат выполнения и возможную ошибку внутри
    }

    println!("minecraft jar finished");

    Ok(())
}

pub async fn download_assets_json<P: AsRef<Path>>(
    client: &ClientWithMiddleware,
    file_path: P,
    version_json: &VersionJson,
) -> UtilResult<()> {
    if let Some(parent) = file_path.as_ref().parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut set = JoinSet::new();
    let url = version_json.asset_index.url.clone();
    let client = client.clone();
    let copy = file_path.as_ref().to_path_buf();
    let file_path = file_path.as_ref().to_path_buf();

    set.spawn(async move {
        let bytes = util::download_file(&client, url).await?;

        let json: Arc<AssetJson> = Arc::new(serde_json::from_slice(&bytes)?);
        util::save_serde(&file_path, json).await?;
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    });

    while let Some(res) = set.join_next().await {
        println!("assets_json: {}", copy.display());
        res??; // Распаковываем результат выполнения и возможную ошибку внутри
    }

    println!("assets_json finished");

    Ok(())
}

async fn download_assets<P: AsRef<Path>>(
    client: &ClientWithMiddleware,
    root_path: P,
    version_json: &VersionJson,
) -> UtilResult<()> {
    let path = util::assets_json_path(
        root_path.as_ref(),
        &version_json.id,
        &version_json.asset_index.id,
    );

    if !path.exists() {
        download_assets_json(client, &path, version_json).await?;
    }

    if !path.exists() {
        return Err("failed to download asset".into());
    }

    let json: AssetJson = util::read_json(path).await?;

    let mut set = JoinSet::new();

    for (_, res) in json.objects {
        let client = client.clone();

        let id = version_json.id.clone();
        let root_path = root_path.as_ref().to_path_buf();
        let hash = res.hash.clone();

        set.spawn(async move {
            download_asset(&client, root_path, &id, &hash).await?;
            Ok::<(), Box<dyn Error + Send + Sync>>(())
        });

        if set.len() > 20
            && let Some(res) = set.join_next().await
        {
            res??;
        }
    }

    while let Some(res) = set.join_next().await {
        res??; // Распаковываем результат выполнения и возможную ошибку внутри
    }

    println!("assets finished");
    Ok(())
}

pub async fn download_asset<P: AsRef<Path>>(
    client: &ClientWithMiddleware,
    root_path: P,
    version: &str,
    hash: &str,
) -> UtilResult<()> {
    let client = client.clone();

    let dir_name = &hash[0..2];
    let local_path = util::objects_path(root_path, version);
    let file_path = local_path.join(dir_name).join(hash);

    let url = format!("{}/{}/{}", RESOURCES_URL, dir_name, hash);

    let bytes = util::download_file(&client, &url).await?;
    util::save_file(file_path, bytes.as_ref()).await?;

    println!("asset {hash} finished");
    Ok(())
}
