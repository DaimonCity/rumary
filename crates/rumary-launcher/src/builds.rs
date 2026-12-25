use crate::api_client::{ApiClient, ApiError, LoginStep};
use crate::app::AppState;
use crate::i18n::Translator;
use crate::sync::{self, SyncError, SyncReport};
use rumary_dto::domain::api::Loader;
use rumary_dto::domain::api::value_object::version::Version;
use rumary_dto::dto::api::response::{GetConfigurationResponse, GetInstanceResponse};
use std::path::PathBuf;
use std::sync::mpsc;
use uuid::Uuid;

/// Результаты фоновых запросов к API, их разбирает поток интерфейса.
pub enum BuildEvent {
    SignedIn,
    TotpRequired(String),
    SignInFailed(ApiError),
    SignedOut(Option<ApiError>),
    Instances(Vec<GetInstanceResponse>),
    Configurations { instance_id: Uuid, configurations: Vec<GetConfigurationResponse> },
    RequestFailed(ApiError),
    SyncProgress { done: usize, total: usize },
    Synced { report: SyncReport, launch: Option<Launch> },
    SyncFailed(SyncFailure),
}

/// Что запустить после синхронизации.
pub struct Launch {
    pub version: String,
    pub loader: String,
    pub loader_version: Option<String>,
    pub game_dir: PathBuf,
}

pub enum SyncFailure {
    Api(ApiError),
    Sync(SyncError),
}

impl From<ApiError> for SyncFailure {
    fn from(err: ApiError) -> Self {
        Self::Api(err)
    }
}

impl From<SyncError> for SyncFailure {
    fn from(err: SyncError) -> Self {
        match err {
            // Сессия закончилась посреди загрузки: путь файла здесь ни при чём.
            SyncError::Download { error: ApiError::SignedOut, .. } => Self::Api(ApiError::SignedOut),
            err => Self::Sync(err),
        }
    }
}

impl AppState {
    pub(crate) fn sign_in(&mut self, login: String, password: String) {
        if self.signing_in {
            return;
        }
        self.signing_in = true;
        self.status = self.translator.t("signing_in");
        let (tx, api) = self.build_context();
        self.rt.spawn(async move {
            let event = match api.login(login, password).await {
                Ok(LoginStep::Done) => BuildEvent::SignedIn,
                Ok(LoginStep::TotpRequired { ticket }) => BuildEvent::TotpRequired(ticket),
                Err(err) => BuildEvent::SignInFailed(err),
            };
            let _ = tx.send(event);
        });
    }

    pub(crate) fn confirm_totp(&mut self, code: String) {
        let Some(ticket) = self.totp_ticket.clone() else {
            return;
        };
        if self.signing_in {
            return;
        }
        self.signing_in = true;
        self.status = self.translator.t("signing_in");
        let (tx, api) = self.build_context();
        self.rt.spawn(async move {
            let event = match api.login_totp(ticket, code).await {
                Ok(()) => BuildEvent::SignedIn,
                Err(err) => BuildEvent::SignInFailed(err),
            };
            let _ = tx.send(event);
        });
    }

    pub(crate) fn sign_out(&self) {
        let (tx, api) = self.build_context();
        self.rt.spawn(async move {
            let _ = tx.send(BuildEvent::SignedOut(api.logout().await.err()));
        });
    }

    pub(crate) fn fetch_instances(&self) {
        let (tx, api) = self.build_context();
        self.rt.spawn(async move {
            let _ = tx.send(match api.instances().await {
                Ok(instances) => BuildEvent::Instances(instances),
                Err(err) => BuildEvent::RequestFailed(err),
            });
        });
    }

    pub(crate) fn fetch_configurations(&self) {
        let Some(instance_id) = self.current_instance().map(|instance| instance.id) else {
            return;
        };
        let (tx, api) = self.build_context();
        self.rt.spawn(async move {
            let _ = tx.send(match api.configurations(instance_id).await {
                Ok(configurations) => BuildEvent::Configurations { instance_id, configurations },
                Err(err) => BuildEvent::RequestFailed(err),
            });
        });
    }

    pub(crate) fn current_instance(&self) -> Option<&GetInstanceResponse> {
        self.instances.get(self.selected_instance?)
    }

    pub(crate) fn current_configuration(&self) -> Option<&GetConfigurationResponse> {
        self.configurations.get(self.selected_configuration?)
    }

    pub(crate) fn select_instance(&mut self, index: Option<usize>) {
        self.selected_instance = index;
        self.configurations.clear();
        self.selected_configuration = None;
        self.fetch_configurations();
    }

    /// Синхронизирует выбранную конфигурацию и при `launch` запускает игру.
    pub(crate) fn sync_build(&mut self, launch: bool) {
        if self.syncing || self.launching {
            return;
        }
        let (Some(instance), Some(configuration)) =
            (self.current_instance(), self.current_configuration())
        else {
            self.status = self.translator.t("configuration_not_selected");
            return;
        };
        let configuration_id = configuration.id;
        let instance_dir = instance.dir_name.clone();
        let (version, loader) = (instance.version.clone(), instance.loader.clone());
        let loader_version = instance.loader_version.clone();
        let root_path = self.config.root_path.clone();

        self.syncing = true;
        self.status = self.translator.t("checking_files");
        let (tx, api) = self.build_context();
        self.rt.spawn(async move {
            let run = async {
                // Состав мог измениться с тех пор, как загрузили список.
                let configuration = api.configuration(configuration_id).await?;
                let game_dir = sync::build_dir(root_path, &instance_dir, &configuration.dir_name)?;
                let report = sync::sync(&api, configuration, game_dir.clone(), |done, total| {
                    if total > 0 {
                        let _ = tx.send(BuildEvent::SyncProgress { done, total });
                    }
                })
                .await?;
                Ok((report, game_dir))
            };
            let event = match run.await {
                Ok((report, game_dir)) => BuildEvent::Synced {
                    report,
                    launch: launch.then_some(Launch { version, loader, loader_version, game_dir }),
                },
                Err(err) => BuildEvent::SyncFailed(err),
            };
            let _ = tx.send(event);
        });
    }

    /// Переключается на другой сервер. Канал новый, поэтому ответы прежнего
    /// сервера уже не попадут в интерфейс.
    pub(crate) fn connect_api(&mut self) -> Result<(), ApiError> {
        self.api = ApiClient::new(&self.config.api_url, crate::config::session_path())?;
        self.channels.builds = mpsc::channel();
        self.signing_in = false;
        self.forget_builds();
        self.signed_in = self.api.has_session();
        Ok(())
    }

    fn forget_builds(&mut self) {
        self.signed_in = false;
        self.totp_ticket = None;
        self.instances.clear();
        self.selected_instance = None;
        self.configurations.clear();
        self.selected_configuration = None;
    }

    fn build_context(&self) -> (mpsc::Sender<BuildEvent>, ApiClient) {
        (self.channels.builds.0.clone(), self.api.clone())
    }

    pub(crate) fn apply_build_event(&mut self, event: BuildEvent) {
        match event {
            BuildEvent::SignedIn => {
                self.signing_in = false;
                self.signed_in = true;
                self.totp_ticket = None;
                self.status = self.translator.t("signed_in");
                self.fetch_instances();
            }
            BuildEvent::TotpRequired(ticket) => {
                self.signing_in = false;
                self.totp_ticket = Some(ticket);
                self.status = self.translator.t("totp_required");
            }
            BuildEvent::SignInFailed(err) => {
                self.signing_in = false;
                self.status = api_error_text(&self.translator, &err);
            }
            BuildEvent::SignedOut(err) => {
                self.forget_builds();
                self.status = match err {
                    // На этом компьютере сессии уже нет, но на сервере она осталась.
                    Some(err) => format!(
                        "{} {}",
                        self.translator.t("signed_out_locally"),
                        api_error_text(&self.translator, &err)
                    ),
                    None => self.translator.t("signed_out"),
                };
            }
            BuildEvent::Instances(instances) => {
                let selected = self.current_instance().map(|instance| instance.id);
                self.instances = instances;
                let index = self
                    .instances
                    .iter()
                    .position(|instance| Some(instance.id) == selected)
                    .or((!self.instances.is_empty()).then_some(0));
                self.select_instance(index);
                if index.is_none() {
                    self.status = self.translator.t("no_instances");
                }
            }
            BuildEvent::Configurations { instance_id, configurations } => {
                // Пока шёл запрос, могли выбрать другую сборку.
                if self.current_instance().map(|instance| instance.id) == Some(instance_id) {
                    self.selected_configuration = (!configurations.is_empty()).then_some(0);
                    self.configurations = configurations;
                }
            }
            BuildEvent::RequestFailed(err) => self.show_api_error(&err),
            BuildEvent::SyncProgress { done, total } => {
                self.status = format!("{} {done}/{total}", self.translator.t("downloading_files"));
            }
            BuildEvent::Synced { report, launch } => {
                self.syncing = false;
                self.status = self
                    .translator
                    .t("build_ready")
                    .replace("{updated}", &report.updated.to_string())
                    .replace("{removed}", &report.removed.to_string());
                if let Some(launch) = launch {
                    match parse_loader(&launch.loader, launch.loader_version.as_deref()) {
                        Some(loader) => {
                            self.prelude_play(launch.version, loader, Some(launch.game_dir));
                        }
                        // Без загрузчика игра запустилась бы без модов сборки.
                        None => {
                            let version = launch.loader_version.unwrap_or_default();
                            let loader = format!("{} {version}", launch.loader);
                            let text = self.translator.t("loader_unsupported");
                            self.status = text.replace("{loader}", loader.trim_end());
                        }
                    }
                }
            }
            BuildEvent::SyncFailed(err) => {
                self.syncing = false;
                match err {
                    SyncFailure::Api(err) => self.show_api_error(&err),
                    SyncFailure::Sync(err) => {
                        self.status = sync_error_text(&self.translator, &err);
                    }
                }
            }
        }
    }

    pub(crate) fn show_api_error(&mut self, err: &ApiError) {
        if matches!(err, ApiError::SignedOut) {
            self.forget_builds();
        }
        self.status = api_error_text(&self.translator, err);
    }
}

fn parse_loader(loader: &str, version: Option<&str>) -> Option<Loader> {
    let version = version.map(|version| Version::try_from(version.to_string()));
    Loader::from_string(loader.to_string(), version.transpose().ok()?).ok()
}

fn api_error_text(translator: &Translator, err: &ApiError) -> String {
    match err {
        ApiError::SignedOut => translator.t("sign_in_required"),
        ApiError::Rejected { message, .. } => format!("{}: {message}", translator.t("server_error")),
        ApiError::Network(message) => format!("{}: {message}", translator.t("network_error")),
        ApiError::InvalidResponse(message) => {
            format!("{}: {message}", translator.t("invalid_response"))
        }
    }
}

fn sync_error_text(translator: &Translator, err: &SyncError) -> String {
    let (key, details) = match err {
        SyncError::DangerousPath(path) => ("dangerous_path", path.clone()),
        SyncError::Corrupted(path) => ("corrupted_file", path.clone()),
        SyncError::Download { path, error } => {
            ("download_failed", format!("{path}. {}", api_error_text(translator, error)))
        }
        err => ("sync_failed", err.to_string()),
    };
    format!("{}: {details}", translator.t(key))
}
