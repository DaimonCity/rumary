use crate::distribution::{API_URL, LAUNCHER_ID, LOCAL_API_URL};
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
    /// Адрес по умолчанию той версии, что записала настройки.
    #[serde(default = "local_api_url")]
    pub default_api_url: String,
}

fn local_api_url() -> String {
    LOCAL_API_URL.to_string()
}

fn app_name() -> String {
    format!("{LAUNCHER_ID}-launcher")
}

impl LauncherConfig {
    pub fn load() -> Self {
        let mut config: Self = confy::load(&app_name(), None).unwrap_or_default();
        config.follow_default_api_url(API_URL);
        config
    }

    pub fn store(&self) {
        let _ = confy::store(&app_name(), None, self);
    }

    /// Сервер переехал и лаунчер обновился: адрес, который игрок не менял,
    /// переезжает вместе с ним.
    fn follow_default_api_url(&mut self, default: &str) {
        if self.api_url == self.default_api_url {
            self.api_url = default.to_string();
        }
        self.default_api_url = default.to_string();
    }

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
            default_api_url: API_URL.to_string(),
        }
    }
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            version: 1,
            root_path: default_client_path(),
            api_url: API_URL.to_string(),
            username: "Player".to_string(),
            access_token: "token".to_string(),
            uuid: Uuid::new_v4().to_string(),
            default_api_url: API_URL.to_string(),
        }
    }
}

fn default_client_path() -> String {
    if cfg!(windows) {
        match std::env::var("APPDATA") {
            Ok(path) => format!("{path}/.{LAUNCHER_ID}"),
            Err(_) => format!(".{LAUNCHER_ID}"),
        }
    } else {
        match std::env::var("HOME") {
            Ok(path) => format!("{path}/.{LAUNCHER_ID}"),
            Err(_) => format!(".{LAUNCHER_ID}"),
        }
    }
}

/// Файл сессии лежит рядом с настройками, но с доступом только для владельца.
pub fn session_path() -> Option<std::path::PathBuf> {
    let config = confy::get_configuration_file_path(&app_name(), None).ok()?;
    Some(config.with_file_name("session.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_untouched_api_url_follows_default() {
        let mut config = LauncherConfig {
            api_url: "https://old.example".into(),
            default_api_url: "https://old.example".into(),
            ..Default::default()
        };
        config.follow_default_api_url("https://new.example");
        assert_eq!(config.api_url, "https://new.example");

        config.api_url = "https://chosen.example".into();
        config.follow_default_api_url("https://newest.example");
        assert_eq!(config.api_url, "https://chosen.example");
        assert_eq!(config.default_api_url, "https://newest.example");
    }
}
