//! Выпуски лаунчера: общее для API, утилиты публикации и самого лаунчера.

use chrono::{DateTime, Utc};
use semver::Version;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherReleaseResponse {
    /// `<система>-<архитектура>`, как в `std::env::consts`: `windows-x86_64`.
    pub platform: String,
    pub version: String,
    pub file_name: String,
    pub sha256: String,
    pub size: i64,
    /// Подпись Ed25519 текста из `release_message`, 128 шестнадцатеричных символов.
    pub signature: String,
    pub created_at: DateTime<Utc>,
    /// Путь на сервере API.
    pub url: String,
}

/// Параметры публикации. Тело запроса — сам файл.
#[derive(Debug, Serialize, Deserialize)]
pub struct PublishLauncherQuery {
    pub file_name: String,
    pub sha256: String,
    pub signature: String,
}

/// Что именно подписано. `launcher_id` и `platform` не дают выдать выпуск за
/// чужой, а `version` — выдать старый выпуск за новый.
pub fn release_message(
    launcher_id: &str,
    platform: &str,
    version: &Version,
    size: u64,
    sha256: &str,
) -> String {
    format!("rumary-launcher-release\n{launcher_id}\n{platform}\n{version}\n{size}\n{sha256}")
}

/// Только `X.Y.Z`: порядок таких версий однозначен.
pub fn parse_release_version(value: &str) -> Option<Version> {
    let version = Version::parse(value).ok()?;
    (version.pre.is_empty() && version.build.is_empty()).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_versions_are_released() {
        assert_eq!(parse_release_version("1.20.3"), Some(Version::new(1, 20, 3)));
        for value in ["", "1.2", "v1.2.3", "1.2.3-beta", "1.2.3+build", "01.2.3", "1.2.3 "] {
            assert_eq!(parse_release_version(value), None, "{value:?}");
        }
    }
}
