use reqwest::header::{COOKIE, HeaderMap, SET_COOKIE};
use reqwest::{Response, StatusCode};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware};
use reqwest_retry::{RetryTransientMiddleware, policies::ExponentialBackoff};
use rumary_dto::dto::api::request::{LoginRequest, TotpLoginRequest};
use rumary_dto::dto::api::response::{
    GetConfigurationResponse, GetInstanceResponse, ProfileResponse, TokenResponse,
    TotpRequiredResponse,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;

const REFRESH_TOKEN_COOKIE: &str = "refresh_token";
const REFRESH_TOKEN_ID_COOKIE: &str = "refresh_token_id";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Ограничивает паузу между порциями, а не всю загрузку: файлы бывают большими.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RETRIES: u32 = 3;

#[derive(Debug)]
pub enum ApiError {
    /// Сессии нет или сервер её больше не принимает.
    SignedOut,
    Rejected { status: StatusCode, message: String },
    Network(String),
    InvalidResponse(String),
}

impl Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SignedOut => f.write_str("sign in required"),
            Self::Rejected { message, .. } => f.write_str(message),
            Self::Network(message) => write!(f, "network error: {message}"),
            Self::InvalidResponse(message) => write!(f, "invalid server response: {message}"),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<reqwest::Error> for ApiError {
    fn from(err: reqwest::Error) -> Self {
        Self::Network(err.to_string())
    }
}

impl From<reqwest_middleware::Error> for ApiError {
    fn from(err: reqwest_middleware::Error) -> Self {
        Self::Network(err.to_string())
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Debug, PartialEq, Eq)]
pub enum LoginStep {
    Done,
    TotpRequired { ticket: String },
}

struct Session {
    /// `None` — сессия загружена с диска, access-токен ещё не получен.
    access_token: Option<String>,
    refresh: RefreshTokens,
}

#[derive(Clone, Serialize, Deserialize)]
struct RefreshTokens {
    refresh_token: String,
    refresh_token_id: String,
}

#[derive(Serialize, Deserialize)]
struct SavedSession {
    /// Токены нельзя отправлять на другой сервер.
    api_url: String,
    #[serde(flatten)]
    refresh: RefreshTokens,
}

/// Клиент API сборок. Клоны делят одну сессию.
#[derive(Clone)]
pub struct ApiClient {
    inner: Arc<Inner>,
}

struct Inner {
    base_url: String,
    /// Без повторов: refresh-токен одноразовый, а вход ограничен по попыткам.
    auth_http: reqwest::Client,
    http: ClientWithMiddleware,
    session_file: Option<PathBuf>,
    session: Mutex<Option<Session>>,
}

impl ApiClient {
    /// Продолжает сессию из `session_file`, если она от этого же сервера.
    pub fn new(base_url: &str, session_file: Option<PathBuf>) -> ApiResult<Self> {
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        let auth_http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            // API не перенаправляет, а пароль и токены не должны уйти на другой адрес.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let retry_policy = ExponentialBackoff::builder().build_with_max_retries(MAX_RETRIES);
        let http = ClientBuilder::new(auth_http.clone())
            .with(RetryTransientMiddleware::new_with_policy(retry_policy))
            .build();
        let session = session_file
            .as_deref()
            .and_then(load_session)
            .filter(|saved| saved.api_url == base_url)
            .map(|saved| Session { access_token: None, refresh: saved.refresh });

        Ok(Self {
            inner: Arc::new(Inner {
                base_url,
                auth_http,
                http,
                session_file,
                session: Mutex::new(session),
            }),
        })
    }

    pub fn has_session(&self) -> bool {
        self.inner.session.try_lock().is_ok_and(|session| session.is_some())
    }

    pub async fn login(&self, login: String, password: String) -> ApiResult<LoginStep> {
        let response = self
            .inner
            .auth_http
            .post(self.inner.url("/api/v1/auth/login")?)
            .json(&LoginRequest { login, password })
            .send()
            .await?;
        let response = check_status(response).await?;
        if response.status() == StatusCode::ACCEPTED {
            let body: TotpRequiredResponse = read_json(response).await?;
            return Ok(LoginStep::TotpRequired { ticket: body.totp_ticket });
        }
        self.inner.start_session(response).await?;
        Ok(LoginStep::Done)
    }

    pub async fn login_totp(&self, totp_ticket: String, totp_code: String) -> ApiResult<()> {
        let response = self
            .inner
            .auth_http
            .post(self.inner.url("/api/v1/auth/login/totp")?)
            .json(&TotpLoginRequest { totp_ticket, totp_code })
            .send()
            .await?;
        self.inner.start_session(check_status(response).await?).await
    }

    /// Локальная сессия стирается, даже если сервер недоступен.
    pub async fn logout(&self) -> ApiResult<()> {
        let result = match self.inner.url("/api/v1/auth/logout") {
            Ok(url) => self.send_authorized(|http| http.post(&url)).await.map(drop),
            Err(err) => Err(err),
        };
        let mut session = self.inner.session.lock().await;
        *session = None;
        self.inner.save_session(None);
        match result {
            Err(ApiError::SignedOut) => Ok(()),
            result => result,
        }
    }

    pub async fn profile(&self) -> ApiResult<ProfileResponse> {
        read_json(self.get("/api/v1/users/me").await?).await
    }

    pub async fn instances(&self) -> ApiResult<Vec<GetInstanceResponse>> {
        read_json(self.get("/api/v1/instances").await?).await
    }

    pub async fn instance(&self, id: Uuid) -> ApiResult<GetInstanceResponse> {
        read_json(self.get(&format!("/api/v1/instance/{id}")).await?).await
    }

    pub async fn configurations(
        &self,
        instance_id: Uuid,
    ) -> ApiResult<Vec<GetConfigurationResponse>> {
        let path = format!("/api/v1/instance/{instance_id}/configurations");
        read_json(self.get(&path).await?).await
    }

    pub async fn configuration(&self, id: Uuid) -> ApiResult<GetConfigurationResponse> {
        read_json(self.get(&format!("/api/v1/configuration/{id}")).await?).await
    }

    /// `path` — путь на сервере API, например `File::url`.
    pub async fn get(&self, path: &str) -> ApiResult<Response> {
        let url = self.inner.url(path)?;
        self.send_authorized(|http| http.get(&url)).await
    }

    async fn send_authorized(
        &self,
        request: impl Fn(&ClientWithMiddleware) -> reqwest_middleware::RequestBuilder,
    ) -> ApiResult<Response> {
        let token = self.access_token(None).await?;
        let response = request(&self.inner.http).bearer_auth(&token).send().await?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return check_status(response).await;
        }

        let token = self.access_token(Some(token)).await?;
        let response = request(&self.inner.http).bearer_auth(&token).send().await?;
        check_status(response).await
    }

    /// Действующий access-токен. `rejected` — токен, который сервер не принял.
    async fn access_token(&self, rejected: Option<String>) -> ApiResult<String> {
        let inner = self.inner.clone();
        // Отдельная задача: если запрос отменят посреди обновления, новый
        // refresh-токен всё равно сохранится, а старый уже недействителен.
        tokio::spawn(async move { inner.access_token(rejected).await })
            .await
            .map_err(|err| ApiError::Network(err.to_string()))?
    }
}

impl Inner {
    fn url(&self, path: &str) -> ApiResult<String> {
        // Без ведущего `/` путь вида `@host` поменял бы адрес сервера.
        if !path.starts_with('/') {
            return Err(ApiError::InvalidResponse(format!("invalid url {path:?}")));
        }
        Ok(format!("{}{path}", self.base_url))
    }

    /// Блокировка держится всё обновление: параллельные запросы ждут его
    /// и получают уже новый токен.
    async fn access_token(&self, rejected: Option<String>) -> ApiResult<String> {
        let mut guard = self.session.lock().await;
        let session = guard.as_mut().ok_or(ApiError::SignedOut)?;
        if let Some(token) = &session.access_token
            && rejected.as_ref() != Some(token)
        {
            return Ok(token.clone());
        }

        let response = self
            .auth_http
            .post(self.url("/api/v1/auth/refresh")?)
            .header(
                COOKIE,
                format!(
                    "{REFRESH_TOKEN_COOKIE}={}; {REFRESH_TOKEN_ID_COOKIE}={}",
                    session.refresh.refresh_token, session.refresh.refresh_token_id
                ),
            )
            .send()
            .await?;
        // 404: сервер не знает такой сессии, например после входа с другого устройства.
        if matches!(response.status(), StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND) {
            *guard = None;
            self.save_session(None);
            return Err(ApiError::SignedOut);
        }

        let renewed = read_session(check_status(response).await?).await?;
        let token = renewed.access_token.clone().unwrap_or_default();
        self.save_session(Some(&renewed.refresh));
        *guard = Some(renewed);
        Ok(token)
    }

    async fn start_session(&self, response: Response) -> ApiResult<()> {
        let session = read_session(response).await?;
        let mut guard = self.session.lock().await;
        self.save_session(Some(&session.refresh));
        *guard = Some(session);
        Ok(())
    }

    /// Без файла сессия продолжит работать до закрытия лаунчера.
    fn save_session(&self, refresh: Option<&RefreshTokens>) {
        let Some(path) = &self.session_file else {
            return;
        };
        let result = match refresh {
            Some(refresh) => write_session(
                path,
                &SavedSession { api_url: self.base_url.clone(), refresh: refresh.clone() },
            ),
            None => match std::fs::remove_file(path) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            },
        };
        if let Err(err) = result {
            eprintln!("failed to save session: {err}");
        }
    }
}

fn load_session(path: &Path) -> Option<SavedSession> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Файл доступен только владельцу и заменяется целиком.
fn write_session(path: &Path, session: &SavedSession) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("tmp");
    match std::fs::remove_file(&temp) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp)?;
    file.write_all(&serde_json::to_vec(session)?)?;
    drop(file);
    std::fs::rename(&temp, path)
}

async fn read_session(response: Response) -> ApiResult<Session> {
    let missing = |name| ApiError::InvalidResponse(format!("missing cookie {name}"));
    let refresh = RefreshTokens {
        refresh_token: cookie(response.headers(), REFRESH_TOKEN_COOKIE)
            .ok_or_else(|| missing(REFRESH_TOKEN_COOKIE))?,
        refresh_token_id: cookie(response.headers(), REFRESH_TOKEN_ID_COOKIE)
            .ok_or_else(|| missing(REFRESH_TOKEN_ID_COOKIE))?,
    };
    let body: TokenResponse = read_json(response).await?;
    Ok(Session { access_token: Some(body.access_token), refresh })
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok()?.split(';').next()?.split_once('='))
        .find(|(key, value)| key.trim() == name && !value.trim().is_empty())
        .map(|(_, value)| value.trim().to_string())
}

async fn read_json<T: DeserializeOwned>(response: Response) -> ApiResult<T> {
    let bytes = response.bytes().await?;
    serde_json::from_slice(&bytes).map_err(|err| ApiError::InvalidResponse(err.to_string()))
}

async fn check_status(response: Response) -> ApiResult<Response> {
    #[derive(Deserialize)]
    struct ErrorBody {
        error: String,
    }

    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let message = match read_json::<ErrorBody>(response).await {
        Ok(body) => body.error,
        Err(_) => format!("HTTP {status}"),
    };
    Err(ApiError::Rejected { status, message })
}

#[cfg(test)]
#[path = "api_client_tests.rs"]
mod tests;
