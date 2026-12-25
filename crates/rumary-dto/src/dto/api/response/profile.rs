use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
pub struct ProfileResponse {
    pub id: Uuid,
    pub login: String,
    pub nickname: String,
    pub has_totp: bool,
}

#[derive(Debug, Serialize)]
pub struct CapabilitiesResponse {
    pub permissions: Vec<String>,
}
