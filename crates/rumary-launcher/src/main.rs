pub mod api_client;
mod app;
mod builds;
mod config;
mod distribution;
pub mod download;
mod i18n;
pub mod launch;
mod layout;
pub mod loader;
mod player;
pub mod result;
pub mod sync;
#[cfg(test)]
mod test_server;
mod ui;
mod update;
pub mod util;
pub mod validation;

use app::LauncherApp;

// Без `tokio::main`: свой рантайм лежит в `AppState`, а внутри другого его
// нельзя уничтожить, и лаунчер падал бы при закрытии.
fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let app = LauncherApp::new()?;
    app.run()?;
    Ok(())
}
