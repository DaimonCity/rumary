use crate::api_client::ApiClient;
use crate::builds::BuildEvent;
use crate::config::{LauncherConfig, session_path};
use crate::download::MANIFEST_URL;
use crate::i18n::Translator;
use crate::result::AppResult;
use crate::ui::{AppWindow, LaunchError};
use crate::update::{self, Channel, UpdateEvent};
use crate::{ui, util};
use reqwest::IntoUrl;
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware};
use reqwest_retry::{RetryTransientMiddleware, policies::ExponentialBackoff};
use rumary_dto::domain::launcher::ChosenVersion;
use rumary_dto::domain::launcher::MinecraftLaunchArgs;
use rumary_dto::domain::launcher::state::OsType;
use rumary_dto::dto::api::response::GetConfigurationResponse;
use rumary_dto::dto::api::response::GetInstanceResponse;
use rumary_dto::mojang::dto::response::{Version, VersionJson, VersionManifest};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::env;
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;
use tokio::runtime::Runtime;

// channels for json
// pub struct JsonChannels
pub struct AppChannels {
    // files: (mpsc::Sender<Vec<FileEntry>>, mpsc::Receiver<Vec<FileEntry>>),
    pub manifest: (
        mpsc::Sender<VersionManifest>,
        mpsc::Receiver<VersionManifest>,
    ),
    pub builds: (mpsc::Sender<BuildEvent>, mpsc::Receiver<BuildEvent>),
    pub launch: (
        mpsc::Sender<Result<MinecraftLaunchArgs, LaunchError>>,
        mpsc::Receiver<Result<MinecraftLaunchArgs, LaunchError>>,
    ),
    pub updates: (mpsc::Sender<UpdateEvent>, mpsc::Receiver<UpdateEvent>),
    pub minecraft: (mpsc::Sender<VersionJson>, mpsc::Receiver<VersionJson>),
    pub status: (mpsc::Sender<String>, mpsc::Receiver<String>),
}

pub struct AppState {
    pub os: OsType,
    pub translator: Translator,
    pub config: LauncherConfig,
    pub show_settings: bool,
    pub instances: Vec<GetInstanceResponse>,
    pub configurations: Vec<GetConfigurationResponse>,
    pub versions: Vec<ChosenVersion>,
    pub selected_instance: Option<usize>,
    pub selected_configuration: Option<usize>,
    pub selected_version: Option<usize>,
    pub status: String,
    pub rt: Runtime,
    pub channels: AppChannels,
    pub reqwest_client: ClientWithMiddleware,
    pub api: ApiClient,
    pub signed_in: bool,
    pub signing_in: bool,
    /// Пароль уже проверен, сервер ждёт код из приложения.
    pub totp_ticket: Option<String>,
    pub syncing: bool,
    /// Игра и загрузчик докачиваются, команда запуска ещё не готова.
    pub launching: bool,
    /// Скачивается новая версия лаунчера.
    pub updating: bool,
    /// Новая версия на месте, ждём удобного момента для перезапуска.
    pub restart: Option<(PathBuf, semver::Version)>,
}

impl AppState {
    fn new() -> AppResult<Self> {
        let config: LauncherConfig = LauncherConfig::load();
        let retry_policy = ExponentialBackoff::builder().build_with_max_retries(5);
        // Без таймаута одно зависшее соединение навсегда остановит запуск игры.
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()?;
        let reqwest_client = ClientBuilder::new(http)
            .with(RetryTransientMiddleware::new_with_policy(retry_policy))
            .build();
        let api = ApiClient::new(&config.api_url, session_path())?;
        let current_os = OsType::try_from(env::consts::OS)?;

        Ok(Self {
            os: current_os,
            translator: Translator::new("ru"),
            config,
            show_settings: false,
            instances: Vec::new(),
            configurations: Vec::new(),
            versions: Vec::new(),
            selected_instance: None,
            selected_configuration: None,
            selected_version: None,
            status: "Ready".to_string(),
            rt: Runtime::new()?,
            channels: AppChannels {
                // files: mpsc::channel(),
                builds: mpsc::channel(),
                manifest: mpsc::channel(),
                minecraft: mpsc::channel(),
                launch: mpsc::channel(),
                updates: mpsc::channel(),
                status: mpsc::channel(),
            },
            reqwest_client,
            signed_in: api.has_session(),
            api,
            signing_in: false,
            totp_ticket: None,
            syncing: false,
            launching: false,
            updating: false,
            restart: None,
        })
    }

    fn check_for_update(&self) {
        let Some(channel) = Channel::built_in() else {
            return;
        };
        let tx = self.channels.updates.0.clone();
        let client = self.reqwest_client.clone();
        self.rt.spawn(update::run(client, channel, move |event| {
            let _ = tx.send(event);
        }));
    }

    pub(crate) fn get_selected_version_name(&self) -> Option<String> {
        let index = self.selected_version?;
        Some(self.versions[index].name.clone())
    }

    pub(crate) fn save_config(&self) {
        self.config.store();
    }

    pub(crate) async fn get_version_url(
        reqwest_client: &ClientWithMiddleware,
        version_id: &str,
    ) -> Result<impl IntoUrl, Box<dyn Error + Send + Sync>> {
        let manifest = Self::get_manifest(reqwest_client).await?;
        let version = Version::get_version(&manifest, version_id).await?;
        let url = version.url.clone();
        Ok(url)
    }

    async fn get_manifest(
        reqwest_client: &ClientWithMiddleware,
    ) -> Result<VersionManifest, Box<dyn Error + Send + Sync>> {
        Ok(util::get_response(reqwest_client, MANIFEST_URL)
            .await?
            .json::<VersionManifest>()
            .await?)
    }
}

pub struct LauncherApp {
    ui: AppWindow,
    _poll_timer: slint::Timer,
}

impl LauncherApp {
    pub fn new() -> AppResult<Self> {
        let ui = AppWindow::new()?;
        let state = Rc::new(RefCell::new(AppState::new()?));

        {
            let state_mut = state.borrow_mut();
            state_mut.check_for_update();
            if state_mut.signed_in {
                state_mut.fetch_instances();
            }
            ui::set_common_ui_values(&ui, &state_mut);
        }

        ui::wire_callbacks(&ui, state.clone());

        let poll_timer = slint::Timer::default();
        let ui_weak = ui.as_weak();
        poll_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || {
                let Some(window) = ui_weak.upgrade() else {
                    return;
                };
                let mut state = state.borrow_mut();
                ui::process_channels(&window, &mut state);
            },
        );

        Ok(Self {
            ui,
            _poll_timer: poll_timer,
        })
    }

    pub fn run(self) -> Result<(), slint::PlatformError> {
        self.ui.run()
    }
}
