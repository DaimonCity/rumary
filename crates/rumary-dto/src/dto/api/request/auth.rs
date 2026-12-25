use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleTypeRequest {
    User = 0,
    VipUser = 1,
    Worker = 2,
    Owner = 3,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AccessLevelRequest {
    pub role_type: RoleTypeRequest,
    pub level: u16,
}
#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub nickname: String,
    pub login: String,
    pub password: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ClaimsRequest {
    pub sub: String,
    pub level: AccessLevelRequest,
    pub exp: usize,
    pub iat: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ClaimsV2Request {
    pub sub: String,
    pub ver: i32,
    /// Есть только у одноразовых билетов (ws, totp). Они подписаны тем же
    /// ключом, поэтому access-токеном считается лишь токен без `purpose`.
    #[serde(default)]
    pub purpose: Option<String>,
    pub exp: usize,
    pub iat: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LoginRequest {
    pub login: String,
    pub password: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TotpLoginRequest {
    /// Билет из ответа `/auth/login`: доказывает, что пароль уже проверен.
    pub totp_ticket: String,
    pub totp_code: String,
}

#[derive(Debug, Deserialize)]
pub struct DeleteMeRequest {
    pub password: String,
}
