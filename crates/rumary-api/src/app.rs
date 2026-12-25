use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::repo::db::PostgresRepo;
use crate::repo::repository::{
    ConfigurationRepository, InstanceRepository, SessionRepository, SettingsRepository,
    LauncherReleaseRepository, StorageRepository, TotpRepository, UserRepository, ModerationRepository,
};
use crate::service::api;
use crate::service::auth::AuthService;
use crate::service::configurations::ConfigurationService;
use crate::service::file::FileService;
use crate::service::launcher::LauncherService;
use crate::service::group_read::GroupsReadFacade;
use crate::service::instances::InstanceService;
use crate::service::moderation::ModerationService;
use crate::service::permissions::{PermissionsFacade, ResourceTypes};
use crate::service::permissions_admin::PermissionsAdminFacade;
use crate::service::settings::SettingsService;
use crate::service::totp::TotpService;
use crate::service::userprofile::UserProfileService;
use crate::state::AppState;
use rumary_perms::{
    GroupDirectory, PermissionAdmin, PermissionService, PermissionStore, ResourceAclStore,
};
use sqlx::migrate::Migrator;
use std::sync::Arc;
use std::time::Duration;

/// TTL кэша эффективных нод. 60 секунд — компромисс LuckPerms: изменение прав
/// вступает в силу почти сразу, но резолвинг графа групп не выполняется
/// на каждый запрос. Явная инвалидация (`invalidate_user`/`invalidate_all`)
/// после админ-операций делает задержку неощутимой.
const PERMISSION_CACHE_TTL: Duration = Duration::from_secs(60);

/// Миграции встроены в бинарник, чтобы запуск не зависел от текущей папки.
static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

pub struct Application {
    config: Arc<Config>,
    state: AppState,
}

pub struct Repositories {
    user_repo: Arc<dyn UserRepository<Error = AppError>>,
    totp_repo: Arc<dyn TotpRepository<Error = AppError>>,
    configuration_repo: Arc<dyn ConfigurationRepository<Error = AppError>>,
    instance_repo: Arc<dyn InstanceRepository<Error = AppError>>,
    session_repo: Arc<dyn SessionRepository<Error = AppError>>,
    settings_repo: Arc<dyn SettingsRepository<Error = AppError>>,
    perms_repo: Arc<dyn PermissionStore>,
    resource_acl_repo: Arc<dyn ResourceAclStore>,
    perms_admin_repo: Arc<dyn PermissionAdmin>,
    group_dir_repo: Arc<dyn GroupDirectory>,
    moderation_repo: Arc<dyn ModerationRepository<Error = AppError>>,
    launcher_repo: Arc<dyn LauncherReleaseRepository<Error = AppError>>,
    storage_repo: Arc<dyn StorageRepository<Error = AppError>>,
}

impl Repositories {
    fn from_postgres(repo: Arc<PostgresRepo>) -> Self {
        let user_repo: Arc<dyn UserRepository<Error = AppError>> = repo.clone();
        let totp_repo: Arc<dyn TotpRepository<Error = AppError>> = repo.clone();
        let configuration_repo: Arc<dyn ConfigurationRepository<Error = AppError>> = repo.clone();
        let instance_repo: Arc<dyn InstanceRepository<Error = AppError>> = repo.clone();
        let session_repo: Arc<dyn SessionRepository<Error = AppError>> = repo.clone();
        let settings_repo: Arc<dyn SettingsRepository<Error = AppError>> = repo.clone();
        let perms_repo: Arc<dyn PermissionStore> = repo.clone();
        let resource_acl_repo: Arc<dyn ResourceAclStore> = repo.clone();
        let perms_admin_repo: Arc<dyn PermissionAdmin> = repo.clone();
        let group_dir_repo: Arc<dyn GroupDirectory> = repo.clone();
        let moderation_repo: Arc<dyn ModerationRepository<Error = AppError>> = repo.clone();
        let launcher_repo: Arc<dyn LauncherReleaseRepository<Error = AppError>> = repo.clone();
        let storage_repo: Arc<dyn StorageRepository<Error = AppError>> = repo.clone();

        Self {
            user_repo,
            totp_repo,
            configuration_repo,
            instance_repo,
            session_repo,
            settings_repo,
            perms_repo,
            resource_acl_repo,
            perms_admin_repo,
            group_dir_repo,
            moderation_repo,
            launcher_repo,
            storage_repo,
        }
    }
}

impl Application {
    pub async fn build(config: Config) -> AppResult<Self> {
        let config = Arc::new(config);
        let repo = Arc::new(PostgresRepo::connect(config.database.clone()).await?);
        Self::run_migrations(&repo).await?;

        let repository = Repositories::from_postgres(repo);

        let state = Self::build_components(config.as_ref(), repository, config.first_time).await?;

        Ok(Self { config, state })
    }

    pub async fn run(self) -> AppResult<()> {
        let listener = tokio::net::TcpListener::bind((self.config.host.as_str(), self.config.port))
            .await
            .map_err(AppError::Io)?;

        axum::serve(listener, api::build_router(Arc::from(self.state)))
            .await
            .map_err(AppError::Io)?;

        Ok(())
    }

    async fn run_migrations(repo: &PostgresRepo) -> AppResult<()> {
        MIGRATOR.run(&repo.get_pool()).await?;
        Ok(())
    }

    async fn build_components(
        config: &Config,
        repositories: Repositories,
        _first_time: bool,
    ) -> AppResult<AppState> {
        let moderation: Arc<dyn crate::services::ModerationProvider<Error = AppError>> =
            Arc::new(ModerationService::new(repositories.moderation_repo));
        let auth = Arc::new(AuthService::new(
            repositories.user_repo.clone(),
            repositories.session_repo.clone(),
            config.jwt_secret.clone(),
            config.access_token_ttl_minutes,
            config.refresh_token_ttl_days,
            config.ws_ticket_ttl_seconds,
            moderation.clone(),
        ));

        let totp = Arc::new(TotpService::new(
            repositories.totp_repo.clone(),
            config.totp_secret_key(),
        ));

        let user_profile = Arc::new(UserProfileService::new(
            repositories.user_repo,
            repositories.totp_repo,
        ));

        let file = Arc::new(FileService::new(
            repositories.storage_repo,
            repositories.settings_repo.clone(),
        ));

        let launcher = Arc::new(LauncherService::new(repositories.launcher_repo, file.clone()));

        let settings = Arc::new(SettingsService::new(repositories.settings_repo));

        let config_service = Arc::new(ConfigurationService::new(repositories.configuration_repo));
        let instance_service = Arc::new(InstanceService::new(repositories.instance_repo));

        let perm_service = Arc::new(PermissionService::from_arc(
            repositories.perms_repo,
            PERMISSION_CACHE_TTL,
        ));
        let group_read = Arc::new(GroupsReadFacade::new(repositories.group_dir_repo.clone()));

        let perms = Arc::new(PermissionsFacade::from_arc(
            perm_service.clone(),
            repositories.resource_acl_repo.clone(),
        ));

        let perms_admin = Arc::new(PermissionsAdminFacade::from_arc(
            perm_service.clone(),
            repositories.perms_admin_repo,
            group_read.clone(),
        ));

        let state = AppState {
            auth,
            user_profile,
            moderation,
            config: config_service,
            instance: instance_service,
            file,
            launcher,
            totp,
            settings,
            perms,
            perms_admin,
            group_read,
            resource_types: Arc::new(ResourceTypes::new()?),
            secure_cookies: config.secure_cookies,
        };

        Ok(state)
    }
}

/// Состояние приложения поверх тестовой БД из `TEST_DATABASE_URL`.
#[cfg(test)]
pub(crate) async fn test_state() -> (Arc<AppState>, sqlx::PgPool) {
    let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL is required");
    let pool = sqlx::PgPool::connect(&url).await.expect("connect test database");
    MIGRATOR.run(&pool).await.expect("apply migrations");

    let config = Config {
        host: String::new(),
        port: 0,
        database: crate::config::DatabaseConfig {
            host: String::new(),
            port: 0,
            user: String::new(),
            password: String::new(),
            db_name: String::new(),
        },
        jwt_secret: "test-jwt-secret-test-jwt-secret-".to_string(),
        totp_secret: "0123456789abcdef0123456789abcdef".to_string(),
        access_token_ttl_minutes: 15,
        refresh_token_ttl_days: 30,
        ws_ticket_ttl_seconds: 60,
        secure_cookies: false,
        first_time: false,
    };
    let repositories = Repositories::from_postgres(Arc::new(PostgresRepo::from_pool(pool.clone())));
    let state = Application::build_components(&config, repositories, false)
        .await
        .expect("build application state");

    (Arc::new(state), pool)
}
