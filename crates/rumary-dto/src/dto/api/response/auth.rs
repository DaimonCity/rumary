use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
}

#[derive(Debug, Serialize)]
pub struct ClaimsResponse {
    pub sub: String,
    pub level: AccessLevelResponse,
    pub exp: usize,
    pub iat: usize,
}

#[derive(Debug, Serialize)]
pub struct ClaimsV2Response {
    pub sub: String,
    pub ver: i32,
    pub exp: usize,
    pub iat: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TotpRequiredResponse {
    pub totp_ticket: String,
}
#[derive(Debug, Clone)]
pub struct SessionTokensResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub refresh_token_id: Uuid,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RoleTypeResponse {
    User = 0,
    VipUser = 1,
    Worker = 2,
    Owner = 3,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct AccessLevelResponse {
    pub role_type: RoleTypeResponse,
    pub level: u16,
}
