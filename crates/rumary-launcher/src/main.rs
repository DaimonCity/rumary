pub mod api_client;
mod app;
mod builds;
mod config;
pub mod download;
mod i18n;
pub mod launch;
pub mod loader;
mod player;
pub mod result;
pub mod sync;
#[cfg(test)]
mod test_server;
mod ui;
pub mod util;
pub mod validation;

use app::LauncherApp;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let app = LauncherApp::new().await?;
    app.run()?;
    Ok(())
}
