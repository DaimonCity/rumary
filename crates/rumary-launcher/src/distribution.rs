//! Чей это лаунчер. Значения задаёт тот, кто его собирает, переменными
//! окружения, см. docs/launcher-updates.md. Проверяет их `build.rs`.

/// Отличает лаунчеры разных проектов: у каждого свои настройки, сессия, папка
/// игры и свои обновления.
pub const LAUNCHER_ID: &str = or(option_env!("RUMARY_LAUNCHER_ID"), "rumary");

/// Название в заголовке окна.
pub const LAUNCHER_NAME: &str = or(option_env!("RUMARY_LAUNCHER_NAME"), "Rumary Launcher");

/// Адрес API по умолчанию, игрок может поменять его в настройках.
pub const API_URL: &str = or(option_env!("RUMARY_API_URL"), LOCAL_API_URL);
pub const LOCAL_API_URL: &str = "http://127.0.0.1:3000";

/// Откуда брать обновления. От настроек игрока не зависит: на каком бы сервере
/// он ни играл, лаунчер обновляет тот, кто его собрал.
pub const UPDATE_URL: &str = or(option_env!("RUMARY_UPDATE_URL"), API_URL);

/// Открытый ключ. Пустой — лаунчер не обновляется, так собирают без настройки.
pub const UPDATE_KEY: &str = or(option_env!("RUMARY_UPDATE_KEY"), "");

pub const VERSION: &str = or(option_env!("RUMARY_LAUNCHER_VERSION"), env!("CARGO_PKG_VERSION"));

/// CI подставляет вместо незаданной переменной пустую строку.
const fn or(value: Option<&'static str>, default: &'static str) -> &'static str {
    match value {
        Some(value) if !value.is_empty() => value,
        _ => default,
    }
}
