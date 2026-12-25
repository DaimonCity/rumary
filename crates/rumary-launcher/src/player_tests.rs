use super::*;
use crate::test_server::{self, ACCOUNT_ID, LOGIN, NICKNAME, PASSWORD};

fn config(username: &str, uuid: &str) -> LauncherConfig {
    LauncherConfig { username: username.into(), uuid: uuid.into(), ..Default::default() }
}

#[tokio::test]
async fn account_gives_nickname_and_id() {
    let (url, state) = test_server::start().await;
    let api = ApiClient::new(&url, None).unwrap();
    let signed_out = Player::from_account(&api).await;
    assert!(matches!(signed_out, Err(PlayerError::Api(ApiError::SignedOut))));

    api.login(LOGIN.into(), PASSWORD.into()).await.unwrap();
    // Истёкший токен обновляется и здесь.
    state.lock().unwrap().access_expired = true;
    let player = Player::from_account(&api).await.unwrap();
    assert_eq!(player, Player { name: NICKNAME.into(), uuid: ACCOUNT_ID });
}

#[test]
fn settings_are_used_without_account() {
    let player = Player::from_config(&config(" Player ", &ACCOUNT_ID.to_string())).unwrap();
    assert_eq!(player, Player { name: "Player".into(), uuid: ACCOUNT_ID });
    assert_eq!(Player::from_config(&config("Player", "broken")).unwrap().uuid, Uuid::nil());

    for name in ["", "ab", "--demo", "two words", "Игрок", "a_name_longer_than_16"] {
        let result = Player::from_config(&config(name, ""));
        assert!(matches!(result, Err(PlayerError::InvalidName(_))), "{name:?}");
    }
}
