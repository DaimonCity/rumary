//! Сервер с теми же ответами, что у API сборок, но без базы данных.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rumary_dto::dto::api::launcher::LauncherReleaseResponse;
use rumary_dto::dto::api::request::{LoginRequest, TotpLoginRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

pub const LOGIN: &str = "player";
/// Отличается от логина: в игру должен попасть именно ник.
pub const NICKNAME: &str = "Steve_1";
pub const ACCOUNT_ID: Uuid = Uuid::from_u128(0x0123_4567_89ab_4cde_8f01_2345_6789_abcd);
pub const TOTP_LOGIN: &str = "player2fa";
pub const PASSWORD: &str = "test-password";
pub const TOTP_CODE: &str = "123456";
const TOTP_TICKET: &str = "ticket";

#[derive(Default)]
pub struct ServerState {
    /// Номер действующей сессии: он же входит в оба токена.
    session: u32,
    pub refreshes: usize,
    pub access_expired: bool,
    pub refresh_status: Option<StatusCode>,
    pub releases: Vec<LauncherReleaseResponse>,
    /// Для выпусков лаунчера ключ — `<платформа>/<версия>`.
    pub files: HashMap<String, Vec<u8>>,
    pub downloads: Vec<String>,
}

pub type Shared = Arc<Mutex<ServerState>>;

pub async fn start() -> (String, Shared) {
    let state = Shared::default();
    let router = Router::new()
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/login/totp", post(login_totp))
        .route("/api/v1/auth/refresh", post(refresh))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/users/me", get(profile))
        .route("/api/v1/instances", get(instances))
        .route("/api/v1/launcher/releases", get(releases))
        .route("/api/v1/launcher/releases/{*path}", get(release_file))
        .route("/files/{*path}", get(download))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, state)
}

fn new_session(state: &mut ServerState) -> Response {
    state.session += 1;
    state.access_expired = false;
    let id = state.session;
    (
        AppendHeaders([
            (header::SET_COOKIE, format!("refresh_token=r{id}; HttpOnly; Path=/")),
            (header::SET_COOKIE, format!("refresh_token_id=i{id}; HttpOnly; Path=/")),
        ]),
        Json(json!({ "access_token": format!("a{id}") })),
    )
        .into_response()
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn is_authorized(state: &ServerState, headers: &HeaderMap) -> bool {
    !state.access_expired
        && headers
            .get(header::AUTHORIZATION)
            .is_some_and(|value| value == format!("Bearer a{}", state.session).as_str())
}

async fn login(State(state): State<Shared>, Json(body): Json<LoginRequest>) -> Response {
    match (body.login.as_str(), body.password.as_str()) {
        (LOGIN, PASSWORD) => new_session(&mut state.lock().unwrap()),
        (TOTP_LOGIN, PASSWORD) => {
            (StatusCode::ACCEPTED, Json(json!({ "totp_ticket": TOTP_TICKET }))).into_response()
        }
        _ => error(StatusCode::UNAUTHORIZED, "invalid credentials"),
    }
}

async fn login_totp(State(state): State<Shared>, Json(body): Json<TotpLoginRequest>) -> Response {
    if body.totp_ticket == TOTP_TICKET && body.totp_code == TOTP_CODE {
        new_session(&mut state.lock().unwrap())
    } else {
        error(StatusCode::UNAUTHORIZED, "invalid totp code")
    }
}

async fn refresh(State(state): State<Shared>, headers: HeaderMap) -> Response {
    // Даём параллельным запросам время столкнуться.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut state = state.lock().unwrap();
    state.refreshes += 1;
    if let Some(status) = state.refresh_status {
        return error(status, "refresh failed");
    }
    let expected = format!("refresh_token=r{0}; refresh_token_id=i{0}", state.session);
    if headers.get(header::COOKIE).is_some_and(|value| value == expected.as_str()) {
        new_session(&mut state)
    } else {
        error(StatusCode::UNAUTHORIZED, "invalid refresh token")
    }
}

async fn logout(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let mut state = state.lock().unwrap();
    if !is_authorized(&state, &headers) {
        return error(StatusCode::UNAUTHORIZED, "invalid access token");
    }
    state.session += 1;
    StatusCode::OK.into_response()
}

async fn profile(State(state): State<Shared>, headers: HeaderMap) -> Response {
    if is_authorized(&state.lock().unwrap(), &headers) {
        let (id, login, nickname) = (ACCOUNT_ID, LOGIN, NICKNAME);
        Json(json!({ "id": id, "login": login, "nickname": nickname, "has_totp": false }))
            .into_response()
    } else {
        error(StatusCode::UNAUTHORIZED, "invalid access token")
    }
}

async fn instances(State(state): State<Shared>, headers: HeaderMap) -> Response {
    if is_authorized(&state.lock().unwrap(), &headers) {
        Json(json!([])).into_response()
    } else {
        error(StatusCode::UNAUTHORIZED, "invalid access token")
    }
}

async fn releases(State(state): State<Shared>) -> Response {
    Json(&state.lock().unwrap().releases).into_response()
}

async fn release_file(State(state): State<Shared>, Path(path): Path<String>) -> Response {
    match state.lock().unwrap().files.get(&path) {
        Some(content) => content.clone().into_response(),
        None => error(StatusCode::NOT_FOUND, "launcher release"),
    }
}

async fn download(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(path): Path<String>,
) -> Response {
    let mut state = state.lock().unwrap();
    if !is_authorized(&state, &headers) {
        return error(StatusCode::UNAUTHORIZED, "invalid access token");
    }
    state.downloads.push(path.clone());
    match state.files.get(&path) {
        Some(content) => content.clone().into_response(),
        None => error(StatusCode::NOT_FOUND, "File not found"),
    }
}
