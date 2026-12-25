use crate::error::{AppError, AppResult};
use crate::repo::repository::{SessionRepository, UserRepository};
use crate::service::totp::TotpService;
use crate::services::{AuthProvider, ModerationProvider};
use crate::state::AppState;
use async_trait::async_trait;
use axum::extract::{FromRef, FromRequestParts};
use chrono::{Duration, Utc};
use http::header;
use jsonwebtoken::{DecodingKey, EncodingKey, Header, Validation, decode, encode};
use moka::future::Cache;
use rumary_dto::domain::api::{LoginOutcome, TotpTicketClaims, User, UserSession};
use rumary_dto::domain::api::{NewUser, RefreshSessionUpdate};
use rumary_dto::domain::api::{WsTicketClaims, WsTicketV2Claims};
use rumary_dto::domain::api::value_object::auth::expiration_time::ExpirationTime;
use rumary_dto::domain::api::value_object::user::{PasswordHash, UserId};
use rumary_dto::domain::api::value_object::auth::tokens::{TokenHash, TokenId};
use rumary_dto::dto::api::request::{
    ClaimsV2Request, LoginRequest, RegisterRequest, TotpLoginRequest,
};
use rumary_dto::dto::api::response::{ClaimsV2Response, SessionTokensResponse, TotpRequiredResponse, WsTicketResponse};
use std::sync::{Arc, LazyLock};
use std::sync::atomic::{AtomicU32, Ordering};
use uuid::Uuid;

/// Хеш для входа с неизвестным логином: та же стоимость bcrypt, что у настоящих.
static DUMMY_PASSWORD_HASH: LazyLock<PasswordHash> = LazyLock::new(|| {
    PasswordHash::try_from("Dummy-Passw0rd!".to_string()).expect("dummy password is valid")
});

const TOTP_TICKET_PURPOSE: &str = "totp";
const TOTP_TICKET_TTL_SECONDS: i64 = 300;
const TOTP_MAX_ATTEMPTS: u32 = 5;
const TOTP_ATTEMPTS_WINDOW: std::time::Duration = std::time::Duration::from_secs(300);
const TOTP_ATTEMPTS_CAPACITY: u64 = 50_000;

#[derive(Clone)]
pub struct AuthService {
    user_repo: Arc<dyn UserRepository<Error = AppError>>,
    session_repo: Arc<dyn SessionRepository<Error = AppError>>,
    jwt_secret: String,
    access_token_ttl_minutes: i64,
    refresh_token_ttl_days: i64,
    ws_ticket_ttl_seconds: i64,
    moderation: Arc<dyn ModerationProvider<Error = AppError>>,
    /// Попытки ввода TOTP-кода: без лимита шесть цифр можно перебрать.
    totp_attempts: Cache<Uuid, Arc<AtomicU32>>,
}

impl AuthService {
    pub fn new(
        user_repo: Arc<dyn UserRepository<Error = AppError>>,
        session_repo: Arc<dyn SessionRepository<Error = AppError>>,
        jwt_secret: String,
        access_token_ttl_minutes: i64,
        refresh_token_ttl_days: i64,
        ws_ticket_ttl_seconds: i64,
        moderation: Arc<dyn ModerationProvider<Error = AppError>>,
    ) -> Self {
        Self {
            user_repo,
            session_repo,
            jwt_secret,
            access_token_ttl_minutes,
            refresh_token_ttl_days,
            ws_ticket_ttl_seconds,
            moderation,
            totp_attempts: Cache::builder()
                .max_capacity(TOTP_ATTEMPTS_CAPACITY)
                .time_to_live(TOTP_ATTEMPTS_WINDOW)
                .build(),
        }
    }

    fn issue_totp_ticket(&self, user: &User) -> AppResult<String> {
        let now = Utc::now();
        let claims = TotpTicketClaims {
            sub: user.id.to_string(),
            ver: user.token_version,
            purpose: TOTP_TICKET_PURPOSE.to_string(),
            exp: (now + Duration::seconds(TOTP_TICKET_TTL_SECONDS)).timestamp() as usize,
            iat: now.timestamp() as usize,
        };

        encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(self.jwt_secret.as_bytes()),
        )
        .map_err(|_| AppError::Token("failed to encode totp ticket".to_string()))
    }

    /// Пользователь, который уже прошёл проверку пароля.
    async fn authenticate_totp_ticket(&self, ticket: &str) -> AppResult<User> {
        let invalid = || AppError::Unauthorized("invalid totp ticket".to_string());

        let claims = decode::<TotpTicketClaims>(
            ticket,
            &DecodingKey::from_secret(self.jwt_secret.as_bytes()),
            &Validation::default(),
        )
        .map_err(|_| invalid())?
        .claims;

        if claims.purpose != TOTP_TICKET_PURPOSE {
            return Err(invalid());
        }

        let user_id = Uuid::parse_str(&claims.sub).map_err(|_| invalid())?;
        let user = self
            .user_repo
            .find_user(user_id.into())
            .await?
            .ok_or_else(invalid)?;

        if claims.ver != user.token_version {
            return Err(invalid());
        }

        Ok(user)
    }

    async fn issue_tokens(&self, user_id: UserId) -> AppResult<SessionTokensResponse> {
        self.moderation.check_api_access(user_id).await?;
        let refresh_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let refresh_token_hash = TokenHash::new(refresh_token.clone())?;

        let refresh_token_id = TokenId::generate();
        let expires_at =
            ExpirationTime::new(Utc::now() + Duration::days(self.refresh_token_ttl_days))?;

        self.session_repo
            .save_refresh_session(
                user_id,
                RefreshSessionUpdate {
                    token_id: refresh_token_id.clone(),
                    refresh_token_hash,
                    expires_at,
                },
            )
            .await?;

        let refreshed_user = self
            .user_repo
            .find_user(user_id)
            .await?
            .ok_or(AppError::NotFound(
                "user was not found while ws ticket".to_string(),
            ))?;

        Ok(SessionTokensResponse {
            access_token: self.encode_access_token(&refreshed_user)?,
            refresh_token,
            refresh_token_id: refresh_token_id.into(),
        })
    }

    fn encode_access_token(&self, user: &User) -> AppResult<String> {
        let now = Utc::now();
        let exp = now + Duration::minutes(self.access_token_ttl_minutes);
        let claims = ClaimsV2Response {
            sub: user.id.to_string(),
            ver: user.token_version,
            exp: exp.timestamp() as usize,
            iat: now.timestamp() as usize,
        };

        encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(self.jwt_secret.as_bytes()),
        )
        .map_err(|_| AppError::Token("failed to encode access token".to_string()))
    }
}

#[async_trait]
impl AuthProvider for AuthService {
    type Error = AppError;

    async fn register(&self, payload: RegisterRequest) -> AppResult<SessionTokensResponse> {
        let password_hash = PasswordHash::try_from(payload.password)?;
        let user = self
            .user_repo
            .create_user(NewUser {
                nickname: payload.nickname.try_into()?,
                login: payload.login.try_into()?,
                password_hash,
            })
            .await?;

        self.issue_tokens(user.id).await
    }

    async fn login(
        &self,
        payload: LoginRequest,
        totp_service: &TotpService,
    ) -> AppResult<LoginOutcome> {
        let user = self
            .user_repo
            .find_user_by_login(payload.login.try_into()?)
            .await?;

        // Ответ и время проверки одинаковы для неизвестного логина и неверного
        // пароля, чтобы по ним нельзя было узнать, какие логины существуют.
        let password_hash = user.as_ref().map_or(&*DUMMY_PASSWORD_HASH, |u| &u.password_hash);
        let is_valid = password_hash.verify(&payload.password).unwrap_or(false);
        let user = user
            .filter(|_| is_valid)
            .ok_or(AppError::Unauthorized("invalid credentials".to_string()))?;

        self.moderation.check_api_access(user.id).await?;

        let res = totp_service.is_enabled(user.id).await?;

        if res {
            return Ok(LoginOutcome::TotpRequired(TotpRequiredResponse {
                totp_ticket: self.issue_totp_ticket(&user)?,
            }));
        }

        self.issue_tokens(user.id).await.map(LoginOutcome::Tokens)
    }

    async fn verify_totp(
        &self,
        payload: TotpLoginRequest,
        totp_service: &TotpService,
    ) -> AppResult<SessionTokensResponse> {
        let user_id = self.authenticate_totp_ticket(&payload.totp_ticket).await?.id;

        self.moderation.check_api_access(user_id).await?;

        // Попытку считаем ДО проверки кода, чтобы параллельные запросы
        // не проскочили мимо лимита.
        let attempts = self
            .totp_attempts
            .get_with(user_id.into(), async { Arc::new(AtomicU32::new(0)) })
            .await;
        if attempts.fetch_add(1, Ordering::Relaxed) >= TOTP_MAX_ATTEMPTS {
            return Err(AppError::Unauthorized(
                "too many totp attempts, try again later".to_string(),
            ));
        }

        if !totp_service.is_enabled(user_id).await?
            || !totp_service
                .verify_user_code(user_id, payload.totp_code.try_into()?)
                .await?
        {
            return Err(AppError::Unauthorized("invalid totp code".to_string()));
        }

        self.totp_attempts.invalidate(&Uuid::from(user_id)).await;

        self.issue_tokens(user_id).await
    }

    async fn refresh(
        &self,
        refresh_token: &str,
        user_session: UserSession
    ) -> AppResult<SessionTokensResponse> {
        let expires_at = user_session.expires_at;
        let user_id = user_session.id;
        if Utc::now() > expires_at {
            self.session_repo.clear_refresh_session(user_id).await?;
            return Err(AppError::Unauthorized(
                "refresh session expired".to_string(),
            ));
        }

        let stored_hash = user_session.refresh_token_hash;
        let is_valid = stored_hash.verify(refresh_token)?;

        if !is_valid {
            return Err(AppError::Unauthorized("invalid refresh token".to_string()));
        }

        self.issue_tokens(user_id).await
    }

    async fn logout(&self, user_id: UserId) -> AppResult<()> {
        self.session_repo.clear_refresh_session(user_id).await?;
        Ok(())
    }

    async fn authenticate_ws_ticket(&self, ticket: &str) -> AppResult<AuthenticatedUser> {
        let claims = decode::<WsTicketV2Claims>(
            ticket,
            &DecodingKey::from_secret(self.jwt_secret.as_bytes()),
            &Validation::default(),
        )
        .map_err(|_| AppError::Unauthorized("invalid websocket ticket".to_string()))?
        .claims;

        if claims.purpose != "ws" {
            return Err(AppError::Unauthorized(
                "invalid websocket ticket".to_string(),
            ));
        }

        let user_id = Uuid::parse_str(&claims.sub)
            .map_err(|_| AppError::Unauthorized("invalid websocket ticket".to_string()))?
            .into();
        let user = self
            .user_repo
            .find_user(user_id)
            .await?
            .ok_or(AppError::NotFound(
                "user was not found in ws ticket".to_string(),
            ))?;

        if claims.ver != user.token_version {
            return Err(AppError::Unauthorized("websocket ticket was revoked".to_owned()));
        }

        self.moderation.check_api_access(user.id).await?;

        Ok(AuthenticatedUser {
            id: user.id,
        })
    }

    async fn issue_ws_ticket(&self, user_id: UserId) -> AppResult<WsTicketResponse> {
        self.moderation.check_api_access(user_id).await?;
        let user = self
            .user_repo
            .find_user(user_id)
            .await?
            .ok_or(AppError::NotFound(
                "user was not found while ws ticket".to_string(),
            ))?;
        let now = Utc::now();
        let exp = now + Duration::seconds(self.ws_ticket_ttl_seconds);
        let claims = WsTicketClaims {
            sub: user.id.to_string(),
            ver: user.token_version,
            purpose: "ws".to_string(),
            exp: exp.timestamp() as usize,
            iat: now.timestamp() as usize,
        };

        let ws_ticket = encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(self.jwt_secret.as_bytes()),
        )
        .map_err(|_| AppError::Token("failed to encode websocket ticket".to_string()))?;

        Ok(WsTicketResponse { ws_ticket })
    }

    async fn authenticate_access_token(&self, token: &str) -> AppResult<AuthenticatedUser> {
        // let claims = decode::<ClaimsRequest>(
        //     token,
        //     &DecodingKey::from_secret(self.jwt_secret.as_bytes()),
        //     &Validation::default(),
        // )
        // .map_err(|_| AppError::Unauthorized("invalid access token".to_string()))?
        // .claims;
        let claims = decode::<ClaimsV2Request>(
            token,
            &DecodingKey::from_secret(self.jwt_secret.as_bytes()),
            &Validation::default(),
        )
        .map_err(|_| AppError::Unauthorized("invalid access token".to_string()))?
        .claims;

        if claims.purpose.is_some() {
            return Err(AppError::Unauthorized("invalid access token".to_string()));
        }

        let user_uuid = Uuid::parse_str(&claims.sub)
            .map_err(|_| AppError::Unauthorized("invalid access token".to_string()))?
            .into();
        let user = self
            .user_repo
            .find_user(user_uuid)
            .await?
            .ok_or(AppError::NotFound(
                "user was not found while auth token".to_string(),
            ))?;

        if claims.ver != user.token_version {
            return Err(AppError::Unauthorized("access token was revoked".to_owned()));
        }

        self.moderation.check_api_access(user.id).await?;

        Ok(AuthenticatedUser {
            id: user.id,
        })
    }

    async fn get_user_session(&self, refresh_token_id: TokenId) -> AppResult<UserSession> {
        self.session_repo
            .find_user_by_token_id(refresh_token_id)
            .await?
            .ok_or(AppError::NotFound(
                "totp user was not found while logging".to_string(),
            ))
    }
}

impl<S> FromRequestParts<S> for AuthenticatedUser
where
    S: Send + Sync,
    Arc<AppState>: FromRef<S>,
{
    type Rejection = AppError;

    fn from_request_parts(
        parts: &mut http::request::Parts,
        state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let state = Arc::<AppState>::from_ref(state);
        let token = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .map(str::to_owned);

        async move {
            let token = token.ok_or(AppError::Unauthorized("missing bearer token".to_string()))?;
            state.auth.authenticate_access_token(&token).await
        }
    }
}

// impl<S> FromRequestParts<S> for MaybeWorkerUser
// where
//     S: Send + Sync,
//     Arc<AppState>: FromRef<S>,
// {
//     type Rejection = AppError;
//
//     fn from_request_parts(
//         parts: &mut http::request::Parts,
//         state: &S,
//     ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
//         let has_header = parts.headers.contains_key(header::AUTHORIZATION);
//         async move {
//             if !has_header {
//                 return Ok(Self(None));
//             }
//
//             let future = AuthenticatedUser::from_request_parts(parts, state);
//             let user = future.await?;
//             match user.access_level.role_type {
//                 RoleType::Worker | RoleType::Owner | RoleType::VipUser | RoleType::User => {
//                     Ok(Self(Some(user)))
//                 }
//             }
//         }
//     }
// }
//
// impl<S> FromRequestParts<S> for AdminUser
// where
//     S: Send + Sync,
//     Arc<AppState>: FromRef<S>,
// {
//     type Rejection = AppError;
//
//     fn from_request_parts(
//         parts: &mut http::request::Parts,
//         state: &S,
//     ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
//         let future = AuthenticatedUser::from_request_parts(parts, state);
//         async move {
//             let user = future.await?;
//             let role = match user.access_level.role_type {
//                 RoleType::Worker | RoleType::Owner => {
//                     Self(user.access_level.role_type, user.access_level.level)
//                 }
//                 RoleType::User | RoleType::VipUser => {
//                     return Err(AppError::Forbidden("admin access required".to_string()));
//                 }
//             };
//
//             Ok(role)
//         }
//     }
// }
// impl<S> FromRequestParts<S> for OwnerUser
// where
//     S: Send + Sync,
//     Arc<AppState>: FromRef<S>,
// {
//     type Rejection = AppError;
//
//     fn from_request_parts(
//         parts: &mut http::request::Parts,
//         state: &S,
//     ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
//         let future = AuthenticatedUser::from_request_parts(parts, state);
//         async move {
//             let user = future.await?;
//             let role = match user.access_level.role_type {
//                 RoleType::Owner => Self,
//                 RoleType::Worker | RoleType::User | RoleType::VipUser => {
//                     return Err(AppError::Forbidden("admin access required".to_string()));
//                 }
//             };
//
//             Ok(role)
//         }
//     }
// }

/// Any user
#[derive(Debug, Clone)]
pub struct AuthenticatedUser {
    pub id: UserId,
}
