use std::fmt::{self, Display};

const MAX_LEN_PATH: usize = 1024;
const MAX_LEN_SEGMENT: usize = 255;

/// SHA-256 содержимого: 64 строчных шестнадцатеричных символа.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileHash(String);

/// Относительный путь внутри сборки через `/`, допустимый и на Windows:
/// лаунчер создаёт по нему файл на компьютере игрока.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BuildPath(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredFileError {
    InvalidHash,
    InvalidPath,
}

impl Display for StoredFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidHash => "invalid file hash",
            Self::InvalidPath => "invalid file path",
        })
    }
}

impl FileHash {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for FileHash {
    type Error = StoredFileError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let valid = value.len() == 64
            && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if valid { Ok(Self(value)) } else { Err(StoredFileError::InvalidHash) }
    }
}

impl BuildPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BuildPath {
    type Error = StoredFileError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() <= MAX_LEN_PATH && value.split('/').all(is_valid_segment) {
            Ok(Self(value))
        } else {
            Err(StoredFileError::InvalidPath)
        }
    }
}

fn is_valid_segment(segment: &str) -> bool {
    // Windows отбрасывает точку и пробел в конце, поэтому сюда же попадают `.` и `..`.
    !segment.is_empty()
        && segment.len() <= MAX_LEN_SEGMENT
        && !segment.ends_with(['.', ' '])
        && !segment
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        && !is_windows_device(segment)
}

fn is_windows_device(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_path_cannot_leave_build_directory() {
        for path in ["mods/a.jar", "options.txt", "config/мод [1.21] (fix).json", "mods/console.jar"] {
            assert!(BuildPath::try_from(path.to_string()).is_ok(), "{path:?}");
        }
        for path in [
            "", "/etc/passwd", "../a", "mods/../../a", "mods//a", "mods/", ".", "a/./b", "C:/a",
            "mods\\..\\a", "a\0b", "mods/a.jar.", "mods/a ", "NUL", "config/com1.txt",
        ] {
            assert!(BuildPath::try_from(path.to_string()).is_err(), "{path:?}");
        }
    }

    #[test]
    fn file_hash_is_lowercase_sha256() {
        assert!(FileHash::try_from("a1".repeat(32)).is_ok());
        for hash in ["A1".repeat(32), "a1".repeat(20), "../".repeat(21) + "a"] {
            assert!(FileHash::try_from(hash).is_err());
        }
    }
}
