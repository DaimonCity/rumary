use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct LauncherConfig {
    pub version: u8,
    pub root_path: String,
    pub api_url: String,
    pub username: String,
    pub access_token: String,
    pub uuid: String,
}

impl LauncherConfig {
    fn _new(
        version: u8,
        root_path: String,
        api_url: String,
        username: String,
        access_token: String,
        uuid: String,
    ) -> Self {
        Self {
            version,
            root_path,
            api_url,
            username,
            access_token,
            uuid,
        }
    }
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            version: 1,
            root_path: default_client_path(),
            api_url: "http://127.0.0.1:3000".to_string(),
            username: "Player".to_string(),
            access_token: "token".to_string(),
            uuid: Uuid::new_v4().to_string(),
        }
    }
}

fn default_client_path() -> String {
    if cfg!(windows) {
        match std::env::var("APPDATA") {
            Ok(path) => format!("{path}/.rumary"),
            Err(_) => ".rumary".to_string(),
        }
    } else {
        match std::env::var("HOME") {
            Ok(path) => format!("{path}/.rumary"),
            Err(_) => ".rumary".to_string(),
        }
    }
}

/// Файл сессии лежит рядом с настройками, но с доступом только для владельца.
pub fn session_path() -> Option<std::path::PathBuf> {
    let config = confy::get_configuration_file_path("rumary-launcher", None).ok()?;
    Some(config.with_file_name("session.json"))
}
