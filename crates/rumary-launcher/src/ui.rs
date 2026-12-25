use crate::app::AppState;
use crate::download::SHARED_FILES;
use crate::launch::{self, BOOTSTRAP_JAR, LaunchPaths};
use crate::layout;
use crate::loader::{self, LoaderProfile};
use crate::player::{Player, PlayerError};
use crate::distribution;
use crate::result::UtilResult;
use crate::update::{self, UpdateEvent};
use crate::util;
use crate::validation::ValidationService;
use reqwest_middleware::ClientWithMiddleware;
use rumary_dto::domain::api::Loader;
use rumary_dto::domain::launcher::state::OsType;
use rumary_dto::domain::launcher::{ChosenVersion, MinecraftLaunchArgs};
use rumary_dto::mojang::dto::response::{VersionJson, VersionManifest};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use uuid::Uuid;

slint::include_modules!();

pub enum LaunchError {
    Player(PlayerError),
    Game(String),
}

/// Едет внутри лаунчера: рядом с игрой его больше некому положить.
const BOOTSTRAP: &[u8] =
    include_bytes!("../../../rumary-bootstrap-1.0-without-token.jar");

impl AppState {
    fn set_language(&mut self, lang: &str) {
        self.translator.set_language(lang);
    }

    /// Запускает игру без сборки, в общей папке версии.
    fn prelude_play(&mut self, version: String) {
        if self.launching || self.syncing {
            return;
        }
        self.launching = true;
        self.status = util::t(&self.translator, "launching");

        let tx = self.channels.launch.0.clone();
        let client = self.reqwest_client.clone();
        let os = self.os;
        let api = self.signed_in.then(|| self.api.clone());
        let config = self.config.clone();

        self.rt.spawn(async move {
            let run = async {
                // До загрузок: без имени игру всё равно не запустить.
                let player = match &api {
                    Some(api) => Player::from_account(api).await,
                    None => Player::from_config(&config),
                }
                .map_err(LaunchError::Player)?;
                let game =
                    prepare_game(&client, &config.root_path, os, &version, &Loader::Vanilla, || {})
                        .await?;
                let game_dir = util::game_path(&game.root, &version);
                game.launch_args(game_dir, &player, os).await
            };
            let _ = tx.send(run.await);
        });
    }

    pub(crate) fn show_launch_error(&mut self, err: LaunchError) {
        match err {
            LaunchError::Player(PlayerError::Api(err)) => self.show_api_error(&err),
            LaunchError::Player(PlayerError::InvalidName(name)) => {
                let text = util::t(&self.translator, "invalid_player_name");
                self.status = text.replace("{name}", &name);
            }
            LaunchError::Game(err) => self.status = err,
        }
    }

    pub(crate) fn run_game(&mut self, args: &MinecraftLaunchArgs) {
        let mut command = launch::java_command(args);
        println!("{command:?}");
        match command.spawn() {
            Ok(_) => self.status = util::t(&self.translator, "launched"),
            Err(error) => self.status = format!("Failed to launch game: {error}"),
        }
    }

    fn apply_update_event(&mut self, event: UpdateEvent) {
        match event {
            UpdateEvent::Downloading { version, percent } => {
                self.updating = true;
                self.status = util::t(&self.translator, "updating_launcher")
                    .replace("{version}", &version.to_string())
                    .replace("{percent}", &percent.to_string());
            }
            // `updating` остаётся: до перезапуска новое начинать незачем.
            UpdateEvent::Installed { version, exe } => self.restart = Some((exe, version)),
            UpdateEvent::Failed(err) => {
                self.updating = false;
                self.status = format!("{}: {err}", util::t(&self.translator, "update_failed"));
            }
        }
    }

    /// Вход, синхронизация и запуск игры могли начаться до обновления.
    fn restart_if_idle(&mut self) {
        if self.signing_in || self.syncing || self.launching {
            return;
        }
        let Some((exe, version)) = self.restart.take() else {
            return;
        };
        match update::restart(&exe, &version) {
            Ok(()) => {
                let _ = slint::quit_event_loop();
            }
            Err(err) => {
                self.updating = false;
                self.status = format!("{}: {err}", util::t(&self.translator, "restart_failed"));
            }
        }
    }

    fn apply_manifest(&mut self, manifest: VersionManifest) {
        self.versions.clear();
        let versions = manifest.versions;
        for version in versions {
            let name = version.id;
            let url = version.url;

            let launcher_version = ChosenVersion {
                id: Uuid::new_v4(),
                name,
                url,
                // version_json: None,
            };

            self.versions.push(launcher_version);
        }
        self.selected_version = if self.versions.is_empty() {
            None
        } else {
            Some(0)
        };
    }
}

/// Скачанные игра и загрузчик.
pub(crate) struct Game {
    /// Абсолютный: игра работает из папки сборки.
    pub root: PathBuf,
    version: Arc<VersionJson>,
    loader: Option<LoaderProfile>,
}

impl Game {
    pub async fn launch_args(
        &self,
        game_dir: PathBuf,
        player: &Player,
        os: OsType,
    ) -> Result<MinecraftLaunchArgs, LaunchError> {
        let error = |err| game_error(&self.version.id, err);
        tokio::fs::create_dir_all(&game_dir).await.map_err(|err| error(err.into()))?;
        let paths = LaunchPaths { root: self.root.clone(), game_dir };
        launch::build(&self.version, self.loader.as_ref(), &paths, player, os)
            .map_err(|err| error(err.into()))
    }
}

fn game_error(version: &str, err: Box<dyn std::error::Error + Send + Sync>) -> LaunchError {
    LaunchError::Game(format!("Minecraft {version}: {err}"))
}

/// Докачивает игру и загрузчик в общие папки.
pub(crate) async fn prepare_game(
    client: &ClientWithMiddleware,
    root_path: &str,
    os: OsType,
    version: &str,
    loader: &Loader,
    on_install: impl FnOnce(),
) -> Result<Game, LaunchError> {
    let _guard = SHARED_FILES.lock().await;
    download_game(client, root_path, os, version, loader, on_install)
        .await
        .map_err(|err| game_error(version, err))
}

async fn download_game(
    client: &ClientWithMiddleware,
    root_path: &str,
    os: OsType,
    version: &str,
    loader: &Loader,
    on_install: impl FnOnce(),
) -> UtilResult<Game> {
    let root = std::path::absolute(root_path)?;
    layout::migrate(&root).await;
    let url = AppState::get_version_url(client, version).await?;
    let service = ValidationService::new(client, url, &root, os).await?;
    service.validate_version().await?;

    let dir = loader::loader_dir(&root, version, loader);
    let libraries = util::libraries_path(&root);
    let profile = loader::prepare(client, &dir, &libraries, version, loader, on_install).await?;

    save_bootstrap(&root).await?;
    tokio::fs::create_dir_all(util::natives_path(&root, version)).await?;
    Ok(Game { root, version: service.version_json, loader: profile })
}

async fn save_bootstrap(root: &Path) -> UtilResult<()> {
    // Уже запущенная игра держит этот файл открытым, зря его не переписываем.
    let bootstrap = root.join(BOOTSTRAP_JAR);
    if tokio::fs::read(&bootstrap).await.ok().as_deref() != Some(BOOTSTRAP) {
        util::save_file(&bootstrap, BOOTSTRAP).await?;
    }
    Ok(())
}

pub fn wire_callbacks(ui: &AppWindow, state: Rc<RefCell<AppState>>) {
    let weak = ui.as_weak();
    ui.on_language_en({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();
                state.set_language("en");
                set_common_ui_values(&window, &state);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_language_ru({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();
                state.set_language("ru");
                set_common_ui_values(&window, &state);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_previous_instance({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();
                let index = previous_index(state.selected_instance, state.instances.len());
                state.select_instance(index);
                set_selection_labels(&window, &state);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_next_instance({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();
                let index = next_index(state.selected_instance, state.instances.len());
                state.select_instance(index);
                set_selection_labels(&window, &state);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_previous_configuration({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();
                state.selected_configuration =
                    previous_index(state.selected_configuration, state.configurations.len());
                set_selection_labels(&window, &state);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_next_configuration({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();
                state.selected_configuration =
                    next_index(state.selected_configuration, state.configurations.len());
                set_selection_labels(&window, &state);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_previous_version({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();
                select_previous_version(&mut state);
                set_selection_labels(&window, &state);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_next_version({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();
                select_next_version(&mut state);
                set_selection_labels(&window, &state);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_play({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();

                if state.current_configuration().is_some() {
                    state.sync_build(true);
                } else if let Some(version) = state.get_selected_version_name() {
                    state.prelude_play(version);
                }
                window.set_status_text(state.status.clone().into());
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_sign_in({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let password = window.get_password().to_string();
                window.set_password("".into());
                state.borrow_mut().sign_in(window.get_login().trim().to_string(), password);
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_confirm_totp({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let code = window.get_totp_code().trim().to_string();
                window.set_totp_code("".into());
                state.borrow_mut().confirm_totp(code);
            }
        }
    });

    ui.on_cancel_totp({
        let state = state.clone();
        move || state.borrow_mut().totp_ticket = None
    });

    ui.on_sign_out({
        let state = state.clone();
        move || state.borrow().sign_out()
    });

    ui.on_refresh_instances({
        let state = state.clone();
        move || state.borrow().fetch_instances()
    });

    ui.on_sync_build({
        let state = state.clone();
        move || state.borrow_mut().sync_build(false)
    });

    let weak = ui.as_weak();
    ui.on_toggle_settings({
        let state = state.clone();
        move || {
            if let Some(window) = weak.upgrade() {
                let mut state = state.borrow_mut();
                state.show_settings = !state.show_settings;
                window.set_settings_visible(state.show_settings);
            }
        }
    });

    ui.on_fetch_versions({
        let state = state.clone();
        move || {
            let state = state.borrow();
            state.download_manifest();
        }
    });

    ui.on_download_selected_version({
        let state = state.clone();
        move || {
            let state = state.borrow();
            if let Some(index) = state.selected_version {
                state.fetch_download_version_json(state.versions[index].clone());
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_save_settings(move || {
        if let Some(window) = weak.upgrade() {
            let mut state = state.borrow_mut();
            if state.syncing {
                // Синхронизация пишет в прежнюю папку с прежнего сервера.
                state.status = util::t(&state.translator, "wait_for_sync");
                return;
            }
            let api_url = window.get_api_url().to_string();
            let api_changed = api_url != state.config.api_url;
            state.config.api_url = api_url;
            state.config.root_path = window.get_client_path().to_string();
            state.config.username = window.get_username().to_string();
            state.save_config();
            if api_changed && let Err(err) = state.connect_api() {
                state.status = err.to_string();
                return;
            }
            if state.signed_in {
                state.fetch_instances();
            }
        }
    });
}

pub fn process_channels(ui: &AppWindow, state: &mut AppState) {
    while let Ok(event) = state.channels.builds.1.try_recv() {
        state.apply_build_event(event);
    }

    while let Ok(manifest) = state.channels.manifest.1.try_recv() {
        state.apply_manifest(manifest);
    }

    while let Ok(minecraft) = state.channels.minecraft.1.try_recv() {
        //..тут нужна функция валидности нынешнего майна
        // например: let is_valid = validation(minecraft)
        // let client = state.reqwest_client.clone();
        // let root_path = state.config.root_path.clone();
        // let selected_version = state.selected_version.unwrap_or(1);
        //  let version_json_url = state.versions[selected_version].url;
        //
        // let validation = ValidationService::new(&client, "https://a.com", &root_path);

        state.download_minecraft_version(minecraft);
    }

    while let Ok(status) = state.channels.status.1.try_recv() {
        state.status = status;
    }
    while let Ok(command) = state.channels.launch.1.try_recv() {
        state.launching = false;
        match command {
            Ok(args) => state.run_game(&args),
            Err(err) => state.show_launch_error(err),
        }
    }

    while let Ok(event) = state.channels.updates.1.try_recv() {
        state.apply_update_event(event);
    }
    state.restart_if_idle();

    ui.set_status_text(state.status.clone().into());
    set_selection_labels(ui, state);
}

pub fn set_common_ui_values(ui: &AppWindow, state: &AppState) {
    let title = format!("{} {}", distribution::LAUNCHER_NAME, distribution::VERSION);
    ui.set_window_title(title.into());

    ui.set_play_label(util::t(&state.translator, "play").into());
    ui.set_settings_label(util::t(&state.translator, "settings").into());
    ui.set_fetch_versions_label(util::t(&state.translator, "get_versions").into());
    ui.set_download_version_label(util::t(&state.translator, "download_selected_version").into());
    ui.set_instance_label(util::t(&state.translator, "instance").into());
    ui.set_configuration_label(util::t(&state.translator, "configuration").into());
    ui.set_login_label(util::t(&state.translator, "login").into());
    ui.set_password_label(util::t(&state.translator, "password").into());
    ui.set_totp_label(util::t(&state.translator, "totp_code").into());
    ui.set_sign_in_label(util::t(&state.translator, "sign_in").into());
    ui.set_sign_out_label(util::t(&state.translator, "sign_out").into());
    ui.set_cancel_label(util::t(&state.translator, "cancel").into());
    ui.set_refresh_label(util::t(&state.translator, "refresh_list").into());
    ui.set_sync_label(util::t(&state.translator, "sync_build").into());
    ui.set_version_label(util::t(&state.translator, "version").into());
    ui.set_api_url_label(util::t(&state.translator, "api_url").into());
    ui.set_client_path_label(util::t(&state.translator, "client_path").into());
    ui.set_username_label(util::t(&state.translator, "username").into());

    ui.set_status_text(state.status.clone().into());
    ui.set_api_url(state.config.api_url.clone().into());
    ui.set_client_path(state.config.root_path.clone().into());
    ui.set_username(state.config.username.clone().into());
    ui.set_settings_visible(state.show_settings);

    set_selection_labels(ui, state);
}

fn set_selection_labels(ui: &AppWindow, state: &AppState) {
    let instance = state
        .current_instance()
        .map(|instance| instance.display_name.clone())
        .unwrap_or_else(|| util::t(&state.translator, "selected_instance_name_empty"));
    let configuration = state
        .current_configuration()
        .map(|configuration| configuration.display_name.clone())
        .unwrap_or_else(|| util::t(&state.translator, "selected_configuration_name_empty"));
    let version = state
        .selected_version
        .and_then(|idx| state.versions.get(idx))
        .map(|version| version.name.clone())
        .unwrap_or_else(|| util::t(&state.translator, "selected_version_empty"));
    ui.set_selected_instance_name(instance.into());
    ui.set_selected_configuration_name(configuration.into());
    ui.set_selected_version_name(version.into());
    ui.set_signed_in(state.signed_in);
    ui.set_totp_visible(state.totp_ticket.is_some());
    ui.set_busy(state.signing_in || state.syncing || state.launching || state.updating);
}

fn previous_index(selected: Option<usize>, len: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(match selected {
        Some(index) if index > 0 => index - 1,
        _ => last,
    })
}

fn next_index(selected: Option<usize>, len: usize) -> Option<usize> {
    (len > 0).then(|| selected.map_or(0, |index| (index + 1) % len))
}

// Бесполезная функция в будущем
fn select_previous_version(state: &mut AppState) {
    if state.versions.is_empty() {
        state.selected_version = None;
        return;
    }
    let len = state.versions.len();
    let next = match state.selected_version {
        Some(0) | None => len - 1,
        Some(index) => index.saturating_sub(1),
    };
    state.selected_version = Some(next);
}
// Бесполезная функция в будущем
fn select_next_version(state: &mut AppState) {
    if state.versions.is_empty() {
        state.selected_version = None;
        return;
    }
    let len = state.versions.len();
    let next = match state.selected_version {
        Some(index) => (index + 1) % len,
        None => 0,
    };
    state.selected_version = Some(next);
}
