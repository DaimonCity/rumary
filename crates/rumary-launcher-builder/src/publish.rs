use crate::Result;
use crate::signing::PrivateKey;
use reqwest::{Client, Response, StatusCode};
use rumary_dto::dto::api::launcher::{
    LauncherReleaseResponse, PublishLauncherQuery, parse_release_version, release_message,
};
use rumary_dto::dto::api::request::LoginRequest;
use rumary_dto::dto::api::response::TokenResponse;
use semver::Version;
use sha2::{Digest, Sha256};
use std::path::Path;

struct Settings {
    api_url: String,
    launcher_id: String,
    key: PrivateKey,
    login: String,
    password: String,
}

impl Settings {
    fn from_env() -> Result<Self> {
        let key = PrivateKey::from_hex(&required("RUMARY_UPDATE_PRIVATE_KEY")?)?;
        if !key.public_hex().eq_ignore_ascii_case(required("RUMARY_UPDATE_KEY")?.trim()) {
            return Err("RUMARY_UPDATE_PRIVATE_KEY не подходит к RUMARY_UPDATE_KEY: \
                        лаунчеры отклонят такое обновление"
                .into());
        }
        let api_url = match optional("RUMARY_UPDATE_URL") {
            Some(url) => url,
            None => required("RUMARY_API_URL")?,
        };
        Ok(Self {
            api_url: api_url.trim().trim_end_matches('/').to_string(),
            launcher_id: optional("RUMARY_LAUNCHER_ID").unwrap_or_else(|| "rumary".to_string()),
            key,
            login: required("RUMARY_PUBLISH_LOGIN")?,
            password: required("RUMARY_PUBLISH_PASSWORD")?,
        })
    }
}

/// GitHub подставляет вместо незаданной переменной пустую строку.
fn optional(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn required(name: &str) -> Result<String> {
    optional(name).ok_or_else(|| format!("не задана переменная {name}").into())
}

pub async fn publish(version: &str, files: &[&str]) -> Result<()> {
    let version = parse_release_version(version).ok_or("версия должна иметь вид X.Y.Z")?;
    let files = files
        .iter()
        .map(|file| file.split_once('=').ok_or(format!("{file}: ожидается <платформа>=<файл>")))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let settings = Settings::from_env()?;
    let http = Client::builder()
        // Пароль и токен не должны уйти на другой адрес.
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    let token = sign_in(&http, &settings).await?;
    let mut result = Ok(());
    for (platform, path) in files {
        result = publish_file(&http, &settings, &token, &version, platform, Path::new(path)).await;
        if let Err(err) = result {
            result = Err(format!("{platform}: {err}").into());
            break;
        }
        println!("{platform}: выпуск {version} опубликован");
    }
    let url = format!("{}/api/v1/auth/logout", settings.api_url);
    let _ = http.post(url).bearer_auth(&token).send().await;
    result
}

async fn sign_in(http: &Client, settings: &Settings) -> Result<String> {
    let response = http
        .post(format!("{}/api/v1/auth/login", settings.api_url))
        .json(&LoginRequest { login: settings.login.clone(), password: settings.password.clone() })
        .send()
        .await?;
    let response = check(response).await?;
    if response.status() == StatusCode::ACCEPTED {
        return Err("у аккаунта для публикации включена 2FA, нужен отдельный аккаунт без неё".into());
    }
    Ok(response.json::<TokenResponse>().await?.access_token)
}

async fn publish_file(
    http: &Client,
    settings: &Settings,
    token: &str,
    version: &Version,
    platform: &str,
    path: &Path,
) -> Result<()> {
    let content = tokio::fs::read(path).await.map_err(|err| format!("{}: {err}", path.display()))?;
    let sha256 = hex::encode(Sha256::digest(&content));
    let message =
        release_message(&settings.launcher_id, platform, version, content.len() as u64, &sha256);
    let extension = if platform.starts_with("windows-") { ".exe" } else { "" };
    let query = PublishLauncherQuery {
        file_name: format!("{}-launcher-{version}-{platform}{extension}", settings.launcher_id),
        sha256: sha256.clone(),
        signature: settings.key.sign_hex(&message),
    };
    let url = format!("{}/api/v1/launcher/releases/{platform}/{version}", settings.api_url);
    let response = http.post(url).query(&query).bearer_auth(token).body(content).send().await?;
    let release: LauncherReleaseResponse = check(response).await?.json().await?;
    if release.sha256 != sha256 {
        return Err("сервер сохранил другой файл".into());
    }
    Ok(())
}

async fn check(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|body| body["error"].as_str().map(str::to_string))
        .unwrap_or(body);
    Err(format!("{status}: {message}").into())
}
