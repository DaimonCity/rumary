//! Под каким именем и UUID игрок заходит в игру.

use crate::api_client::{ApiClient, ApiError};
use crate::config::LauncherConfig;
use rumary_dto::domain::api::value_object::user::Nickname;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    pub name: String,
    pub uuid: Uuid,
}

#[derive(Debug)]
pub enum PlayerError {
    Api(ApiError),
    InvalidName(String),
}

impl Player {
    /// Ограничения ника на сервере те же, что у имени в Minecraft.
    fn new(name: String, uuid: Uuid) -> Result<Self, PlayerError> {
        match Nickname::try_from(name.clone()) {
            Ok(_) => Ok(Self { name, uuid }),
            Err(_) => Err(PlayerError::InvalidName(name)),
        }
    }

    /// Ник могли сменить, поэтому перед запуском он запрашивается заново.
    /// UUID — это id аккаунта, при смене ника он остаётся прежним.
    pub async fn from_account(api: &ApiClient) -> Result<Self, PlayerError> {
        let profile = api.profile().await.map_err(PlayerError::Api)?;
        Self::new(profile.nickname, profile.id)
    }

    /// Без входа в аккаунт имя берётся из настроек лаунчера.
    pub fn from_config(config: &LauncherConfig) -> Result<Self, PlayerError> {
        let uuid = Uuid::parse_str(&config.uuid).unwrap_or_default();
        Self::new(config.username.trim().to_string(), uuid)
    }
}

#[cfg(test)]
#[path = "player_tests.rs"]
mod tests;
