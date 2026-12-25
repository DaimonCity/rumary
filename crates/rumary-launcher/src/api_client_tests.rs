use super::*;
use crate::test_server::{self, LOGIN, PASSWORD, TOTP_CODE, TOTP_LOGIN};

async fn signed_in(url: &str, session_file: Option<PathBuf>) -> ApiClient {
    let api = ApiClient::new(url, session_file).unwrap();
    let step = api.login(LOGIN.into(), PASSWORD.into()).await.unwrap();
    assert_eq!(step, LoginStep::Done);
    api
}

#[tokio::test]
async fn wrong_password_shows_server_message() {
    let (url, state) = test_server::start().await;
    let api = ApiClient::new(&url, None).unwrap();
    let error = api.login(LOGIN.into(), "wrong".into()).await.unwrap_err();
    assert_eq!(error.to_string(), "invalid credentials");
    assert!(matches!(api.instances().await, Err(ApiError::SignedOut)));
    assert_eq!(state.lock().unwrap().refreshes, 0);
}

#[tokio::test]
async fn totp_login_uses_ticket() {
    let (url, _) = test_server::start().await;
    let api = ApiClient::new(&url, None).unwrap();
    let step = api.login(TOTP_LOGIN.into(), PASSWORD.into()).await.unwrap();
    let LoginStep::TotpRequired { ticket } = step else {
        panic!("totp must be required");
    };
    assert!(!api.has_session());
    // Неверный код не сжигает билет.
    assert!(api.login_totp(ticket.clone(), "000000".into()).await.is_err());
    api.login_totp(ticket, TOTP_CODE.into()).await.unwrap();
    api.instances().await.unwrap();
}

#[tokio::test]
async fn parallel_requests_share_one_refresh() {
    let (url, state) = test_server::start().await;
    let api = signed_in(&url, None).await;
    state.lock().unwrap().access_expired = true;

    let mut requests = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let api = api.clone();
        requests.spawn(async move { api.instances().await.map(drop) });
    }
    for result in requests.join_all().await {
        result.unwrap();
    }
    assert_eq!(state.lock().unwrap().refreshes, 1);
}

#[tokio::test]
async fn cancelled_request_keeps_rotated_session() {
    let (url, state) = test_server::start().await;
    let api = signed_in(&url, None).await;
    state.lock().unwrap().access_expired = true;

    // Отменяем запрос, пока сервер обновляет сессию.
    let request = tokio::time::timeout(Duration::from_millis(25), api.instances()).await;
    assert!(request.is_err());
    api.instances().await.unwrap();
    assert_eq!(state.lock().unwrap().refreshes, 1);
}

#[tokio::test]
async fn session_survives_restart_only_on_same_server() {
    let (url, _) = test_server::start().await;
    let (other_url, other_state) = test_server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.json");
    signed_in(&url, Some(file.clone())).await;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }

    let other = ApiClient::new(&other_url, Some(file.clone())).unwrap();
    assert!(matches!(other.instances().await, Err(ApiError::SignedOut)));
    assert_eq!(other_state.lock().unwrap().refreshes, 0);

    // Дважды: после первого обновления на диске должен лежать новый токен.
    for _ in 0..2 {
        let api = ApiClient::new(&url, Some(file.clone())).unwrap();
        api.instances().await.unwrap();
    }

    let api = ApiClient::new(&url, Some(file.clone())).unwrap();
    api.logout().await.unwrap();
    assert!(!api.has_session() && !file.exists());
}

#[tokio::test]
async fn only_rejected_refresh_ends_session() {
    let (url, state) = test_server::start().await;
    let api = signed_in(&url, None).await;
    let set_refresh = |status| {
        let mut state = state.lock().unwrap();
        state.access_expired = true;
        state.refresh_status = status;
    };

    set_refresh(Some(StatusCode::INTERNAL_SERVER_ERROR));
    assert!(matches!(api.instances().await, Err(ApiError::Rejected { .. })));
    set_refresh(None);
    api.instances().await.unwrap();

    set_refresh(Some(StatusCode::UNAUTHORIZED));
    assert!(matches!(api.instances().await, Err(ApiError::SignedOut)));
    assert!(!api.has_session());
}

#[tokio::test]
async fn file_url_cannot_change_server() {
    let (url, _) = test_server::start().await;
    let api = signed_in(&url, None).await;
    for path in ["@evil.example/a", "http://evil.example/a", ""] {
        assert!(matches!(api.get(path).await, Err(ApiError::InvalidResponse(_))), "{path:?}");
    }
}
