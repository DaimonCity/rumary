use crate::Result;
use aws_lc_rs::rand;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use std::io::Write;
use std::path::Path;

const SEED_LEN: usize = 32;

/// Закрытый ключ Ed25519, в тексте — 64 шестнадцатеричных символа.
pub struct PrivateKey {
    seed: [u8; SEED_LEN],
    pair: Ed25519KeyPair,
}

impl PrivateKey {
    pub fn generate() -> Result<Self> {
        let mut seed = [0; SEED_LEN];
        rand::fill(&mut seed)?;
        Self::from_seed(seed)
    }

    pub fn from_hex(value: &str) -> Result<Self> {
        let mut seed = [0; SEED_LEN];
        // Саму строку в ошибку не выводим: это секрет.
        hex::decode_to_slice(value.trim(), &mut seed)
            .map_err(|_| "закрытый ключ должен состоять из 64 шестнадцатеричных символов")?;
        Self::from_seed(seed)
    }

    fn from_seed(seed: [u8; SEED_LEN]) -> Result<Self> {
        Ok(Self { pair: Ed25519KeyPair::from_seed_unchecked(&seed)?, seed })
    }

    pub fn public_hex(&self) -> String {
        hex::encode(self.pair.public_key())
    }

    pub fn sign_hex(&self, message: &str) -> String {
        hex::encode(self.pair.sign(message.as_bytes()))
    }

    /// Не перезаписывает существующий файл: старый ключ восстановить нельзя.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path).map_err(|err| format!("{}: {err}", path.display()))?;
        writeln!(file, "{}", hex::encode(self.seed))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};

    #[test]
    fn saved_key_signs_the_same_way() {
        let path = std::env::temp_dir().join(format!("rumary-key-{}", std::process::id()));
        let key = PrivateKey::generate().unwrap();
        key.save(&path).unwrap();
        // Второй раз файл не трогаем.
        assert!(PrivateKey::generate().unwrap().save(&path).is_err());
        let loaded = PrivateKey::from_hex(&std::fs::read_to_string(&path).unwrap()).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(loaded.public_hex(), key.public_hex());
        let signature = hex::decode(loaded.sign_hex("message")).unwrap();
        let public = UnparsedPublicKey::new(&ED25519, hex::decode(key.public_hex()).unwrap());
        assert!(public.verify(b"message", &signature).is_ok());
        assert!(public.verify(b"massage", &signature).is_err());
        assert!(PrivateKey::from_hex("abc").is_err());
    }
}
