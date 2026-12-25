use crate::domain::api::value_object::user::PasswordHashError;
use bcrypt::{DEFAULT_COST, hash, verify};
use std::fmt::Display;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct TokenId(Uuid);

impl TokenId {
    pub fn generate() -> Self {
        Self(Uuid::new_v4())
    }
}

impl From<TokenId> for Uuid {
    fn from(id: TokenId) -> Self {
        id.0
    }
}

impl From<Uuid> for TokenId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

#[derive(Clone, Debug)]
pub struct TokenHash(String);

impl TokenHash {
    pub fn new(token: String) -> Result<Self, PasswordHashError> {
        let hash = hash(token, DEFAULT_COST).map_err(PasswordHashError::HashingFailed)?;
        Ok(Self(hash))
    }

    pub fn verify(&self, token: &str) -> Result<bool, PasswordHashError> {
        verify(token, &self.0).map_err(PasswordHashError::VerifyingFailed)
    }

    pub fn from_stored(value: String) -> Self {
        Self(value)
    }
}

impl From<TokenHash> for String {
    fn from(value: TokenHash) -> Self {
        value.0
    }
}

impl Display for TokenId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl Display for TokenHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_hash_accepts_only_its_own_token() {
        let hash = TokenHash::new("refresh-token".to_string()).unwrap();

        assert!(hash.verify("refresh-token").unwrap());
        assert!(!hash.verify("other-token").unwrap());
    }
}
