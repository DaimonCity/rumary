use crate::download::{
    fetch_assets, fetch_jars, fetch_verified, get_assets_json, get_version_json,
};
use crate::launch;
use crate::result::ValidationResult;
use crate::util;
use reqwest::IntoUrl;
use reqwest_middleware::ClientWithMiddleware;
use rumary_dto::domain::launcher::state::OsType;
use rumary_dto::mojang::dto::response::{AssetJson, VersionJson};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct ValidationService {
    pub version_json: Arc<VersionJson>,
    assets_json: Arc<AssetJson>,
    reqwest_client: Arc<ClientWithMiddleware>,
    root_path: Arc<PathBuf>,
    os: OsType,
}

impl ValidationService {
    pub async fn new<U: IntoUrl, P: AsRef<Path>>(
        client: &ClientWithMiddleware,
        url: U,
        root_path: P,
        os: OsType,
    ) -> ValidationResult<Self> {
        let version_json = get_version_json(client, url).await?;
        Self::for_version(client, version_json, root_path, os).await
    }

    pub async fn for_version<P: AsRef<Path>>(
        client: &ClientWithMiddleware,
        version_json: VersionJson,
        root_path: P,
        os: OsType,
    ) -> ValidationResult<Self> {
        let assets_json = get_assets_json(client, &version_json.asset_index.url).await?;

        Ok(Self {
            version_json: Arc::new(version_json),
            assets_json: Arc::new(assets_json),
            reqwest_client: Arc::new(client.clone()),
            root_path: Arc::new(root_path.as_ref().to_path_buf()),
            os,
        })
    }

    pub async fn validate_version(&self) -> ValidationResult<bool> {
        let client_task = self.validate_client();
        let assets_json_task = self.validate_assets_json();
        let assets_task = self.validate_assets();
        let libs_task = self.validate_libs();

        let (client_res, assets_json_res, assets_res, libs_res) =
            tokio::join!(client_task, assets_json_task, assets_task, libs_task);

        if let Err(e) = client_res {
            eprintln!("client_res error: {}", e);
            return Err(e);
        }

        if let Err(e) = assets_json_res {
            eprintln!("assets_json_res error: {}", e);
            return Err(e);
        }

        if let Err(e) = assets_res {
            eprintln!("assets_res error: {}", e);
            return Err(e);
        }

        if let Err(e) = libs_res {
            eprintln!("libs_res error: {}", e);
            return Err(e);
        }

        Ok(true)
    }

    async fn validate_libs(&self) -> ValidationResult<()> {
        let libs_path = util::libraries_path(self.root_path.as_ref());
        let jars = launch::game_libraries(&self.version_json.libraries, self.os)?;
        fetch_jars(&self.reqwest_client, &libs_path, &jars).await
    }

    async fn validate_client(&self) -> ValidationResult<()> {
        let dir = util::minecraft_jar_path(self.root_path.as_ref(), &self.version_json.id);
        let client = &self.version_json.downloads.client;
        let path = dir.join("client.jar");
        fetch_verified(&self.reqwest_client, &path, &client.url, Some(&client.sha1)).await
    }

    async fn validate_assets_json(&self) -> ValidationResult<()> {
        let index = &self.version_json.asset_index;
        let path = util::assets_json_path(self.root_path.as_ref(), &index.id);
        fetch_verified(&self.reqwest_client, &path, &index.url, Some(&index.sha1)).await
    }

    async fn validate_assets(&self) -> ValidationResult<()> {
        let dir = util::objects_path(self.root_path.as_ref());
        fetch_assets(&self.reqwest_client, &dir, &self.assets_json).await
    }
}
