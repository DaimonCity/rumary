use crate::app::AppState;
use crate::util;
use crate::validation::ValidationService;
use rumary_dto::domain::launcher::state::OsType;
use rumary_dto::domain::launcher::{ChosenVersion, MinecraftLaunchArgs};
use rumary_dto::mojang::dto::response::VersionManifest;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use uuid::Uuid;

slint::include_modules!();

const BOOTSTRAP_MAIN_CLASS: &str = "net.daimon.bootstrap.Main";

impl AppState {
    fn set_language(&mut self, lang: &str) {
        self.translator.set_language(lang);
    }

    /// Без `game_dir` игра использует общую папку версии.
    pub(crate) fn prelude_play(&self, version: String, game_dir: Option<PathBuf>) {
        let tx = self.channels.validation_service.0.clone();
        let status = self.channels.status.0.clone();

        let client = self.reqwest_client.clone();
        let root_path = self.config.root_path.clone();

        self.rt.spawn(async move {
            let service = match Self::get_version_url(&client, &version).await {
                Ok(url) => ValidationService::new(&client, url, &root_path).await,
                Err(err) => Err(err),
            };
            match service {
                Ok(service) => {
                    let _ = tx.send((service, game_dir));
                }
                Err(err) => {
                    let _ = status.send(format!("Minecraft {version}: {err}"));
                }
            }
        });
    }

    fn launch_game(&self, validation_service: ValidationService, build_dir: Option<PathBuf>) {
        let tx = self.channels.launch.0.clone();

        let root_path = self.config.root_path.clone();
        let os = self.os;

        self.rt.spawn(async move {
            if validation_service
                .validate_version()
                .await
                .unwrap_or_else(|e| {
                    eprintln!("validate checking has found error: {e}");
                    false
                })
            {
                let version_json = validation_service.version_json.clone();
                let version = version_json.id.clone();

                let mut jars = Vec::new();
                // jars.push("rumary-bootstrap-1.0.jar".into());
                jars.push("rumary-bootstrap-1.0-without-token.jar".into());

                let lib_path = util::get_libraries_path(&root_path, &version);
                util::collect_jars(lib_path.as_path(), &mut jars);

                let client_jar_path = util::minecraft_jar_path(&root_path, &version)
                    .join("client.jar")
                    .to_string_lossy()
                    .to_string();

                let sep = if os == OsType::Windows { ";" } else { ":" };

                jars.push(client_jar_path);

                let classpath = jars.join(sep);

                let assets_path = util::assets_path(&root_path, &version);
                util::verify_path(assets_path.as_path()).await.unwrap();

                let assets_path = assets_path.as_path().to_string_lossy().to_string();

                let game_dir =
                    build_dir.unwrap_or_else(|| util::game_path(&root_path, &version));
                util::verify_path(game_dir.as_path()).await.unwrap();

                let game_dir = game_dir.as_path().to_string_lossy().to_string();

                let asset_index = version_json.asset_index.id.clone();

                // let game_args = version_json.clone().arguments.clone().unwrap().game.unwrap();
                // do to struct with that var-s

                let mut game_args: HashMap<String, String> = HashMap::new();
                game_args.insert("username".into(), "Daimon".into());
                game_args.insert("uuid".into(), "00000000-0000-0000-0000-000000000000".into());
                game_args.insert("accessToken".into(), "1234567890abcdef".into());
                game_args.insert("gameDir".into(), game_dir);
                game_args.insert("versionType".into(), "release".into());
                game_args.insert("version".into(), version);
                game_args.insert("assetsDir".into(), assets_path);
                game_args.insert("assetIndex".into(), asset_index);

                let command = MinecraftLaunchArgs {
                    // main_class: version_json.main_class.clone(),
                    main_class: BOOTSTRAP_MAIN_CLASS.to_string(),
                    jvm_args: vec!["-Xmx2G".into()],
                    game_args,
                    classpath,
                };

                let _ = tx.send(command);
            }
        });
    }

    fn run_game(&mut self, command: MinecraftLaunchArgs) {
        self.status = util::t(&self.translator, "launching");

        let root_path = &self.config.root_path;
        let classpath = &command.classpath;

        let mut cmd = Command::new("java");
        cmd.current_dir(root_path);

        for arg in command.jvm_args {
            cmd.arg(arg);
        }

        cmd.arg("-cp");
        cmd.arg(classpath);
        cmd.arg(command.main_class);

        for arg in command.game_args {
            let key = arg.0;
            let value = arg.1;
            let game_arg = format!("--{key}");
            cmd.arg(game_arg);
            cmd.arg(value);
        }

        println!("{:?}", cmd);
        match cmd.spawn() {
            Ok(_) => self.status = util::t(&self.translator, "launched"),
            Err(error) => self.status = format!("Failed to launch game: {error}"),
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
                    state.prelude_play(version, None);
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

    while let Ok(command) = state.channels.launch.1.try_recv() {
        state.run_game(command);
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

        let minecraft = Arc::new(minecraft);
        state.download_minecraft_version(minecraft.clone());
    }

    while let Ok((service, game_dir)) = state.channels.validation_service.1.try_recv() {
        state.launch_game(service, game_dir);
    }
    while let Ok(status) = state.channels.status.1.try_recv() {
        state.status = status;
    }

    ui.set_status_text(state.status.clone().into());
    set_selection_labels(ui, state);
}

pub fn set_common_ui_values(ui: &AppWindow, state: &AppState) {
    ui.set_window_title("Rumary Launcher".into());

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
    ui.set_busy(state.signing_in || state.syncing);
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
