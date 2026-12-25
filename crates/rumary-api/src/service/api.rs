use crate::error::{AppError, AppResult};
use crate::service::auth::AuthenticatedUser;
use crate::service::permissions::ResourceAction;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Path, Query};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, patch, put};
use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use rumary_dto::domain::api::{Configuration, LoginOutcome, SetBuildFile};
use rumary_dto::domain::api::group::ListGroupsQuery;
use rumary_dto::domain::api::share_target::ShareTarget;
use rumary_dto::domain::api::value_object::configuration::ConfigurationId;
use rumary_dto::domain::api::value_object::file::{BuildPath, FileHash};
use rumary_dto::domain::api::value_object::instance::InstanceId;
use rumary_dto::domain::api::value_object::totp::TotpCode;
use rumary_dto::domain::api::value_object::user::UserId as ApiUserId;
use rumary_dto::domain::perms::value_object::expiration::NodeExpiry;
use rumary_dto::domain::perms::value_object::group::{GroupName, GroupWeight};
use rumary_dto::domain::perms::value_object::node::PermissionKey;
use rumary_dto::domain::perms::value_object::resource::ResourceType;
use rumary_dto::domain::perms::value_object::user::UserId as PermsUserId;
use rumary_dto::domain::perms::{ContextSet, GroupListQuery, NodeValue};
use rumary_dto::dto::api::launcher::{LauncherReleaseResponse, PublishLauncherQuery};
use rumary_dto::dto::api::request::NewGroupRequest;
use rumary_dto::dto::api::request::share_target::ShareTargetRequest;
use rumary_dto::dto::api::request::totp::TotpCodeRequest;
use rumary_dto::dto::api::request::{
    AddGroupMemberRequest, AddGroupParentRequest, BuildPathQuery, CreateUserBanRequest, DeleteMeRequest,
    InstancePathRequest, LoginRequest, NewConfigurationRequest, NewInstanceRequest,
    RegisterRequest, RevokeUserBanRequest, SetBuildFilesRequest, TotpLoginRequest,
    UpdateConfigurationRequest,
    UpdateGroupPermissionsRequest, UpdateGroupWeightRequest, UpdateInstanceRequest,
    UploadFileQuery,
};
use rumary_dto::dto::api::response::group::{
    GetGroupResponse, GroupPermissionResponse, GroupSummaryResponse,
};
use rumary_dto::dto::api::response::{CapabilitiesResponse, ProfileResponse, TotpSetupResponse};
use rumary_dto::dto::api::response::{
    BuildFileResponse, ConfigurationFilesResponse, GetConfigurationResponse, GetInstanceResponse,
    ImportFilesResponse, SessionTokensResponse, StoredFileResponse, TokenResponse,
    UserBanResponse,
};
use rumary_perms::{PermissionError, require_outranks};
use serde_json::json;
use futures_util::TryStreamExt;
use std::sync::Arc;
use tokio_util::io::StreamReader;
use uuid::Uuid;

const REFRESH_TOKEN_COOKIE: &str = "refresh_token";
const REFRESH_TOKEN_ID_COOKIE: &str = "refresh_token_id";
const UI_PERMISSION_KEYS: &[&str] = &[
    "*",
    "instance.list",
    "instance.create",
    "instance.update",
    "instance.delete",
    "instance.configurations.list",
    "configuration.get",
    "configuration.create",
    "configuration.update",
    "configuration.delete",
    "configuration.download",
    "file.list",
    "file.create",
    "file.delete",
    "launcher.create",
    "launcher.delete",
    "user.ban",
    "user.ban.permanent",
    "user.unban",
    "settings.instance_path.update",
    "settings.instance_path.delete",
    "group.list",
    "group.get",
    "group.create",
    "group.delete",
    "group.weight.update",
    "group.permissions.update",
    "group.parents.update",
    "group.members.create",
    "group.members.delete",
];

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/login/totp", post(verify_totp))
        .route("/api/v1/auth/refresh", post(refresh))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/2fa/enable", post(enable_totp))
        .route("/api/v1/2fa/confirm", post(confirm_totp))
        .route("/api/v1/2fa/disable", delete(disable_totp))
        .route("/api/v1/users/me", get(user_get_me).delete(delete_me))
        .route("/api/v1/users/me/capabilities", get(user_capabilities))
        .route("/api/v1/user/{user_id}", get(user_get).delete(delete_user))
        .route(
            "/api/v1/user/{user_id}/bans",
            get(list_user_bans).post(create_user_ban),
        )
        .route(
            "/api/v1/user/{user_id}/bans/{ban_id}",
            delete(revoke_user_ban),
        )
        .route(
            "/api/v1/settings/instance_path",
            post(set_instance_path).delete(remove_instance_path),
        )
        .route(
            "/api/v1/download/{config_id}/{*filepath}",
            get(download_file_handler),
        )
        .route("/api/v1/launcher/releases", get(list_launcher_releases))
        .route(
            "/api/v1/launcher/releases/{platform}/{version}",
            get(download_launcher)
                .post(publish_launcher)
                .delete(delete_launcher_release),
        )
        .route("/api/v1/files", get(list_files).post(upload_file))
        .route("/api/v1/files/import", post(import_files))
        .route("/api/v1/files/{sha256}", delete(delete_file))
        .route(
            "/api/v1/instance/{instance_id}/files",
            get(list_instance_files)
                .put(set_instance_files)
                .delete(remove_instance_file),
        )
        .route(
            "/api/v1/configuration/{config_id}/files",
            get(list_configuration_files)
                .put(set_configuration_files)
                .delete(remove_configuration_file),
        )
        .route("/api/v1/instance", post(create_instance))
        .route(
            "/api/v1/instance/{instance_id}",
            get(get_instance)
                .patch(update_instance)
                .delete(delete_instance),
        )
        .route("/api/v1/instances", get(list_instance))
        .route("/api/v1/configuration", post(create_configuration))
        .route(
            "/api/v1/configuration/{config_id}",
            get(get_configuration)
                .patch(update_configuration)
                .delete(delete_configuration),
        )
        .route(
            "/api/v1/instance/{instance_id}/configurations",
            get(list_configuration),
        )
        .route("/api/v1/groups", get(list_groups).post(create_group))
        .route("/api/v1/groups/{name}", get(get_group).delete(delete_group))
        .route("/api/v1/groups/{name}/weight", put(update_group_weight))
        .route(
            "/api/v1/groups/{name}/permissions",
            patch(update_group_permissions),
        )
        .route("/api/v1/groups/{name}/parents", post(add_group_parent))
        .route(
            "/api/v1/groups/{name}/parents/{parent}",
            delete(remove_group_parent),
        )
        .route("/api/v1/groups/{name}/members", post(add_group_member))
        .route(
            "/api/v1/groups/{name}/members/{user_id}",
            delete(remove_group_member),
        )
        .with_state(state)
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

///////////////////
// AUTH
///////////////////

async fn register(
    jar: CookieJar,
    State(state): State<Arc<AppState>>,
    Json(payload): Json<RegisterRequest>,
) -> AppResult<(CookieJar, Json<TokenResponse>)> {
    let tokens = state.auth.register(payload).await?;
    let user = {
        let user = state
            .auth
            .authenticate_access_token(&tokens.access_token)
            .await?;
        state.user_profile.get(user.id).await?
    };

    let resource = user.resource_ref()?;
    state
        .perms_admin
        .add_user_to_group(
            user.id.into(),
            &GroupName::try_from("user".to_string())?,
            &ContextSet::empty(),
            None,
        )
        .await?;
    state
        .perms
        .register_created_resource(user.id.into(), &resource, &[])
        .await?;
    Ok((
        with_session_cookies(jar, &state, &tokens),
        Json(TokenResponse {
            access_token: tokens.access_token,
        }),
    ))
}

async fn login(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    Json(payload): Json<LoginRequest>,
) -> AppResult<Response> {
    match state.auth.login(payload, state.totp.as_ref()).await? {
        LoginOutcome::Tokens(tokens) => Ok((
            with_session_cookies(jar, &state, &tokens),
            Json(TokenResponse {
                access_token: tokens.access_token,
            }),
        )
            .into_response()),
        LoginOutcome::TotpRequired(response) => {
            Ok((http::StatusCode::ACCEPTED, Json(response)).into_response())
        }
    }
}

async fn verify_totp(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    Json(payload): Json<TotpLoginRequest>,
) -> AppResult<(CookieJar, Json<TokenResponse>)> {
    let tokens = state.auth.verify_totp(payload, &state.totp).await?;
    Ok((
        with_session_cookies(jar, &state, &tokens),
        Json(TokenResponse {
            access_token: tokens.access_token,
        }),
    ))
}

/// Ключ Права: auth.session.update
async fn refresh(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
) -> AppResult<(CookieJar, Json<TokenResponse>)> {
    let refresh_token = jar
        .get(REFRESH_TOKEN_COOKIE)
        .map(|cookie| cookie.value().to_string())
        .ok_or(AppError::Unauthorized("missing refresh token".to_string()))?;
    let refresh_token_id = jar
        .get(REFRESH_TOKEN_ID_COOKIE)
        .and_then(|cookie| Uuid::parse_str(cookie.value()).ok())
        .ok_or(AppError::Unauthorized(
            "missing refresh token id".to_string(),
        ))?;

    let user_session = state
        .auth
        .clone()
        .get_user_session(refresh_token_id.into())
        .await?;
    let user_id = user_session.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("auth.session")?,
            ResourceAction::Update,
            &ContextSet::empty(),
        )
        .await?;

    let tokens = state.auth.refresh(&refresh_token, user_session).await?;
    Ok((
        with_session_cookies(jar, &state, &tokens),
        Json(TokenResponse {
            access_token: tokens.access_token,
        }),
    ))
}

async fn logout(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    auth_user: AuthenticatedUser,
) -> AppResult<CookieJar> {
    state.auth.logout(auth_user.id).await?;
    Ok(clear_session_cookies(jar, &state))
}

///////////////////
// TOTP
///////////////////

async fn enable_totp(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<TotpSetupResponse>> {
    let totp = state.totp.enable_for_user(auth_user.id).await?;
    Ok(Json(TotpSetupResponse {
        otp_auth_url: totp.to_url()?.to_string(),
    }))
}

async fn confirm_totp(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(totp_code): Json<TotpCodeRequest>,
) -> AppResult<http::StatusCode> {
    let totp_code: TotpCode = totp_code.code().try_into()?;

    state.totp.confirm_for_user(auth_user.id, totp_code).await?;
    Ok(http::StatusCode::CREATED)
}

async fn disable_totp(
    state: State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(totp_code): Json<TotpCodeRequest>,
) -> AppResult<http::StatusCode> {
    let totp_code: TotpCode = totp_code.code().try_into()?;
    state.totp.delete_for_user(auth_user.id, totp_code).await?;
    Ok(http::StatusCode::NO_CONTENT)
}
///////////////////

///////////////////
// USERS
///////////////////

/// Ключ Права: user.get (RBAC) + ACL по конкретному профилю
async fn user_get_me(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<ProfileResponse>> {
    user_get(Path(*auth_user.id), State(state), auth_user).await
}

async fn user_update_me(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::status::StatusCode> {
    todo!()
}

async fn user_capabilities(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<CapabilitiesResponse>> {
    let user_id = auth_user.id.into();
    let context = ContextSet::empty();
    let mut permissions = Vec::new();

    for raw_key in UI_PERMISSION_KEYS {
        let key = PermissionKey::try_from(*raw_key).map_err(PermissionError::from)?;
        if state.perms.service().check(user_id, &key, &context).await {
            permissions.push((*raw_key).to_string());
        }
    }

    Ok(Json(CapabilitiesResponse { permissions }))
}

/// Ключ Права: user.get (RBAC) + ACL по конкретному профилю
async fn user_get(
    Path(user_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<ProfileResponse>> {
    let actor_id = auth_user.id.into();
    let user = state.user_profile.get(user_id.into()).await?;
    let resource = user.resource_ref()?;

    state
        .perms
        .require_resource_access(
            actor_id,
            &resource,
            ResourceAction::Get,
            user.is_public,
            &ContextSet::empty(),
        )
        .await?;

    let has_totp = state.totp.is_enabled(user_id.into()).await?;
    Ok(Json(user.to_profile_response(has_totp)))
}

/// Ключ права: user.ban + строгая проверка ранга.
async fn create_user_ban(
    Path(target_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<CreateUserBanRequest>,
) -> AppResult<(http::StatusCode, Json<UserBanResponse>)> {
    let actor_id = auth_user.id;
    let target_id = ApiUserId::from(target_id);
    state
        .perms
        .require_action_on_user(
            actor_id.into(),
            target_id.into(),
            &ResourceType::try_from("user")?,
            ResourceAction::Ban,
            &ContextSet::empty(),
        )
        .await?;

    if payload.expires_at.is_none() {
        state
            .perms
            .require_action_on_user(
                actor_id.into(),
                target_id.into(),
                &ResourceType::try_from("user")?,
                ResourceAction::BanPermanent,
                &ContextSet::empty(),
            )
            .await?;
    }

    let ban = state
        .moderation
        .ban_user(actor_id, target_id, payload)
        .await?;
    Ok((http::StatusCode::CREATED, Json(ban.into())))
}

/// Ключ права: user.ban + строгая проверка ранга.
async fn list_user_bans(
    Path(target_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<Vec<UserBanResponse>>> {
    let actor_id = auth_user.id;
    let target_id = ApiUserId::from(target_id);
    state
        .perms
        .require_action_on_user(
            actor_id.into(),
            target_id.into(),
            &ResourceType::try_from("user")?,
            ResourceAction::Ban,
            &ContextSet::empty(),
        )
        .await?;

    let bans = state.moderation.list_user_bans(target_id).await?;
    Ok(Json(bans.into_iter().map(Into::into).collect()))
}

/// Ключ права: user.unban + строгая проверка ранга.
async fn revoke_user_ban(
    Path((target_id, ban_id)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<RevokeUserBanRequest>,
) -> AppResult<Json<UserBanResponse>> {
    let actor_id = auth_user.id;
    let target_id = ApiUserId::from(target_id);
    state
        .perms
        .require_action_on_user(
            actor_id.into(),
            target_id.into(),
            &ResourceType::try_from("user")?,
            ResourceAction::Unban,
            &ContextSet::empty(),
        )
        .await?;

    let ban = state
        .moderation
        .revoke_user_ban(actor_id, target_id, ban_id.into(), payload)
        .await?;
    Ok(Json(ban.into()))
}

/// Ключ Права: user.delete (RBAC) + ACL по конкретному профилю
async fn delete_me(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    auth_user: AuthenticatedUser,
    Json(payload): Json<DeleteMeRequest>,
) -> AppResult<CookieJar> {
    let user_id = auth_user.id;
    let user = state.user_profile.get(user_id).await?;
    let resource = user.resource_ref()?;

    state
        .perms
        .require_resource_access(
            user_id.into(),
            &resource,
            ResourceAction::Delete,
            user.is_public,
            &ContextSet::empty(),
        )
        .await?;

    let is_valid = user.password_hash.verify(&payload.password)?;
    if !is_valid {
        // не 401: сессия действительна, клиент не должен обновлять её и повторять запрос
        return Err(AppError::Forbidden("invalid password".to_string()));
    }

    state.user_profile.delete(user_id).await?;
    state.perms.cleanup_deleted_resource(&resource).await?;

    Ok(clear_session_cookies(jar, &state))
}

/// Ключ Права: user.delete (RBAC) + ACL + строгая проверка ранга.
/// Только для чужих профилей: свой удаляется через `delete_me`, с паролем.
async fn delete_user(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Path(user_id): Path<Uuid>,
) -> AppResult<http::StatusCode> {
    let target_id = user_id.into();
    let actor_id = auth_user.id;

    if actor_id == target_id {
        return Err(AppError::Forbidden(
            "use /api/v1/users/me to delete your own account".to_string(),
        ));
    }

    let target_user = state.user_profile.get(target_id).await?;
    let resource = target_user.resource_ref()?;

    state
        .perms
        .require_resource_access(
            actor_id.into(),
            &resource,
            ResourceAction::Delete,
            target_user.is_public,
            &ContextSet::empty(),
        )
        .await?;

    // `user.*` включает bypass_acl, поэтому без ранга admin удалил бы owner.
    require_outranks(
        state.perms.service().store().as_ref(),
        actor_id.into(),
        target_id.into(),
    )
    .await?;

    state.user_profile.delete(target_id).await?;
    state.perms.cleanup_deleted_resource(&resource).await?;
    Ok(http::StatusCode::NO_CONTENT)
}

///////////////////
// INSTANCE
///////////////////

/// Ключ Права: instance.create
async fn create_instance(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<NewInstanceRequest>,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("instance")?,
            ResourceAction::Create,
            &ContextSet::empty(),
        )
        .await?;
    let share_with: Vec<ShareTarget> = payload
        .share_with
        .iter()
        .cloned()
        .map(ShareTargetRequest::into_domain)
        .collect::<Result<_, _>>()?;

    let instance = state.instance.create(payload.try_into()?).await?;

    state
        .perms
        .register_created_resource(user_id.into(), &instance.resource_ref()?, &share_with)
        .await?;

    Ok(http::StatusCode::CREATED)
}

/// Ключ Права: instance.get
async fn get_instance(
    Path(instance_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<GetInstanceResponse>> {
    let user_id = auth_user.id;
    let instance_id = InstanceId::from(instance_id);

    let instance = state.instance.get(instance_id).await?;
    let resource = instance.resource_ref()?;

    state
        .perms
        .require_resource_access(
            user_id.into(),
            &resource,
            ResourceAction::Get,
            instance.is_public,
            &ContextSet::empty(),
        )
        .await?;

    Ok(Json(instance.into()))
}

/// Ключ Права: instance.list
async fn list_instance(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<Vec<GetInstanceResponse>>> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("instance")?,
            ResourceAction::List,
            &ContextSet::empty(),
        )
        .await?;

    let all = state.instance.list().await?;

    let mut visible = Vec::new();
    for instance in all {
        let resource = instance.resource_ref()?;
        if state
            .perms
            .can_access_resource(
                user_id.into(),
                &resource,
                ResourceAction::Get,
                instance.is_public,
                &ContextSet::empty(),
            )
            .await
        {
            visible.push(instance.into());
        }
    }

    Ok(Json(visible))
}

/// Ключ Права: instance.update
async fn update_instance(
    Path(instance_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<UpdateInstanceRequest>,
) -> AppResult<Json<GetInstanceResponse>> {
    let user_id = auth_user.id;
    let instance_id = InstanceId::from(instance_id);

    let instance = state.instance.get(instance_id).await?;
    let resource = instance.resource_ref()?;

    state
        .perms
        .require_resource_access(
            user_id.into(),
            &resource,
            ResourceAction::Update,
            instance.is_public,
            &ContextSet::empty(),
        )
        .await?;

    let updated = state
        .instance
        .update(instance_id, payload.try_into()?)
        .await?;
    Ok(Json(updated.into()))
}

/// Ключ Права: instance.delete
async fn delete_instance(
    Path(instance_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;
    let instance_id = InstanceId::from(instance_id);

    let instance = state.instance.get(instance_id).await?;
    let resource = instance.resource_ref()?;

    state
        .perms
        .require_resource_access(
            user_id.into(),
            &resource,
            ResourceAction::Delete,
            instance.is_public,
            &ContextSet::empty(),
        )
        .await?;

    state.instance.delete(instance_id).await?;
    state.perms.cleanup_deleted_resource(&resource).await?;

    Ok(http::StatusCode::NO_CONTENT)
}

///////////////////
// CONFIGURATION
///////////////////

async fn configuration_response(
    state: &AppState,
    config: Configuration,
) -> AppResult<GetConfigurationResponse> {
    let files = state.file.resolve(config.id).await?;
    Ok(GetConfigurationResponse::new(config, files))
}

/// Ключ Права: configuration.create
async fn create_configuration(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<NewConfigurationRequest>,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("configuration")?,
            ResourceAction::Create,
            &ContextSet::empty(),
        )
        .await?;

    let share_with: Vec<ShareTarget> = payload
        .share_with
        .iter()
        .cloned()
        .map(ShareTargetRequest::into_domain)
        .collect::<Result<_, _>>()?;
    let config = state.config.create(payload.try_into()?).await?;

    state
        .perms
        .register_created_resource(user_id.into(), &config.resource_ref()?, &share_with)
        .await?;

    Ok(http::StatusCode::CREATED)
}

/// Ключ Права: configuration.get
async fn get_configuration(
    Path(config_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<GetConfigurationResponse>> {
    let user_id = auth_user.id;
    let config_id = ConfigurationId::from(config_id);

    let config = state.config.get(config_id).await?;
    let resource = config.resource_ref()?;

    state
        .perms
        .require_resource_access(
            user_id.into(),
            &resource,
            ResourceAction::Get,
            config.is_public,
            &ContextSet::empty(),
        )
        .await?;

    Ok(Json(configuration_response(&state, config).await?))
}

/// Ключ Права: instance.configurations.list
async fn list_configuration(
    Path(instance_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<Vec<GetConfigurationResponse>>> {
    let user_id = auth_user.id;
    let instance_id = InstanceId::from(instance_id);

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("instance.configurations")?,
            ResourceAction::List,
            &ContextSet::empty(),
        )
        .await?;

    let all = state.config.list_for_instance(instance_id).await?;

    let mut visible = Vec::new();

    for config in all {
        let resource = config.resource_ref()?;
        if state
            .perms
            .can_access_resource(
                user_id.into(),
                &resource,
                ResourceAction::Get,
                config.is_public,
                &ContextSet::empty(),
            )
            .await
        {
            visible.push(configuration_response(&state, config).await?);
        }
    }

    Ok(Json(visible))
}

/// Ключ Права: configuration.update
async fn update_configuration(
    Path(config_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<UpdateConfigurationRequest>,
) -> AppResult<Json<GetConfigurationResponse>> {
    let user_id = auth_user.id;
    let config_id = ConfigurationId::from(config_id);

    let config = state.config.get(config_id).await?;
    let resource = config.resource_ref()?;

    state
        .perms
        .require_resource_access(
            user_id.into(),
            &resource,
            ResourceAction::Update,
            config.is_public,
            &ContextSet::empty(),
        )
        .await?;

    let updated = state.config.update(config_id, payload.try_into()?).await?;
    Ok(Json(configuration_response(&state, updated).await?))
}

/// Ключ Права: configuration.delete
async fn delete_configuration(
    Path(config_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;
    let config_id = ConfigurationId::from(config_id);

    let config = state.config.get(config_id).await?;
    let resource = config.resource_ref()?;

    state
        .perms
        .require_resource_access(
            user_id.into(),
            &resource,
            ResourceAction::Delete,
            config.is_public,
            &ContextSet::empty(),
        )
        .await?;

    state.config.delete(config_id).await?;
    state.perms.cleanup_deleted_resource(&resource).await?;

    Ok(http::StatusCode::NO_CONTENT)
}

/// Ключ Права: configuration.download
async fn download_file_handler(
    Path((config_id, filepath)): Path<(Uuid, String)>,
    headers: http::HeaderMap,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::Response<Body>> {
    let user_id = auth_user.id;
    let config_id = ConfigurationId::from(config_id);

    let config = state.config.get(config_id).await?;
    let resource = config.resource_ref()?;

    state
        .perms
        .require_resource_access(
            user_id.into(),
            &resource,
            ResourceAction::Download,
            config.is_public,
            &ContextSet::empty(),
        )
        .await?;

    state.file.stream_file(config_id, filepath, &headers).await
}

///////////////////
// LAUNCHER
///////////////////

async fn require_launcher_action(
    state: &AppState,
    user: &AuthenticatedUser,
    action: ResourceAction,
) -> AppResult<()> {
    let resource = ResourceType::try_from("launcher")?;
    state.perms.require_action(user.id.into(), &resource, action, &ContextSet::empty()).await
}

/// Без входа: лаунчер скачивают и обновляют до входа в аккаунт.
async fn list_launcher_releases(
    State(state): State<Arc<AppState>>,
) -> AppResult<Json<Vec<LauncherReleaseResponse>>> {
    Ok(Json(state.launcher.list().await?))
}

/// Без входа, как и список.
async fn download_launcher(
    Path((platform, version)): Path<(String, String)>,
    headers: http::HeaderMap,
    State(state): State<Arc<AppState>>,
) -> AppResult<http::Response<Body>> {
    state.launcher.download(&platform, &version, &headers).await
}

/// Тело запроса — файл лаунчера. 409, если эта версия уже выпущена с другим файлом.
///
/// Ключ Права: launcher.create
async fn publish_launcher(
    Path((platform, version)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Query(query): Query<PublishLauncherQuery>,
    body: Body,
) -> AppResult<Json<LauncherReleaseResponse>> {
    require_launcher_action(&state, &auth_user, ResourceAction::Create).await?;
    let content = StreamReader::new(body.into_data_stream().map_err(std::io::Error::other));
    let release = state.launcher.publish(platform, &version, query, content, auth_user.id).await?;
    Ok(Json(release))
}

/// Ключ Права: launcher.delete
async fn delete_launcher_release(
    Path((platform, version)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::StatusCode> {
    require_launcher_action(&state, &auth_user, ResourceAction::Delete).await?;
    state.launcher.delete(&platform, &version).await?;
    Ok(http::StatusCode::NO_CONTENT)
}

///////////////////
// FILES
///////////////////

async fn require_file_action(
    state: &AppState,
    user: &AuthenticatedUser,
    action: ResourceAction,
) -> AppResult<()> {
    state
        .perms
        .require_action(
            user.id.into(),
            &ResourceType::try_from("file")?,
            action,
            &ContextSet::empty(),
        )
        .await
}

/// Ключ Права: file.list
async fn list_files(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<Vec<StoredFileResponse>>> {
    require_file_action(&state, &auth_user, ResourceAction::List).await?;
    let files = state.file.list().await?;
    Ok(Json(files.into_iter().map(Into::into).collect()))
}

/// Тело запроса — содержимое файла. 201, если файл новый, 200, если такое
/// содержимое уже хранится.
///
/// Ключ Права: file.create
async fn upload_file(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Query(query): Query<UploadFileQuery>,
    body: Body,
) -> AppResult<(http::StatusCode, Json<StoredFileResponse>)> {
    require_file_action(&state, &auth_user, ResourceAction::Create).await?;
    let content = StreamReader::new(body.into_data_stream().map_err(std::io::Error::other));
    let (file, is_new) = state
        .file
        .store(query.name.try_into()?, content, auth_user.id)
        .await?;
    let status = if is_new { http::StatusCode::CREATED } else { http::StatusCode::OK };
    Ok((status, Json(file.into())))
}

/// Ключ Права: file.create
async fn import_files(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<ImportFilesResponse>> {
    require_file_action(&state, &auth_user, ResourceAction::Create).await?;
    Ok(Json(state.file.import(auth_user.id).await?))
}

/// Ключ Права: file.delete
async fn delete_file(
    Path(sha256): Path<String>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::StatusCode> {
    require_file_action(&state, &auth_user, ResourceAction::Delete).await?;
    state.file.delete(&FileHash::try_from(sha256)?).await?;
    Ok(http::StatusCode::NO_CONTENT)
}

/// Состав видит и меняет только тот, кто может менять саму сборку.
async fn require_instance_update(
    state: &AppState,
    user: &AuthenticatedUser,
    id: Uuid,
) -> AppResult<InstanceId> {
    let instance = state.instance.get(id.into()).await?;
    state
        .perms
        .require_resource_access(
            user.id.into(),
            &instance.resource_ref()?,
            ResourceAction::Update,
            instance.is_public,
            &ContextSet::empty(),
        )
        .await?;
    Ok(instance.id)
}

async fn require_configuration_update(
    state: &AppState,
    user: &AuthenticatedUser,
    id: Uuid,
) -> AppResult<Configuration> {
    let config = state.config.get(id.into()).await?;
    state
        .perms
        .require_resource_access(
            user.id.into(),
            &config.resource_ref()?,
            ResourceAction::Update,
            config.is_public,
            &ContextSet::empty(),
        )
        .await?;
    Ok(config)
}

fn into_set_files(request: SetBuildFilesRequest) -> AppResult<Vec<SetBuildFile>> {
    request
        .files
        .into_iter()
        .map(|file| Ok(file.try_into()?))
        .collect()
}

/// Ключ Права: instance.update
async fn list_instance_files(
    Path(instance_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<Vec<BuildFileResponse>>> {
    let id = require_instance_update(&state, &auth_user, instance_id).await?;
    let files = state.file.instance_files(id).await?;
    Ok(Json(files.into_iter().map(Into::into).collect()))
}

/// Ключ Права: instance.update
async fn set_instance_files(
    Path(instance_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<SetBuildFilesRequest>,
) -> AppResult<http::StatusCode> {
    let id = require_instance_update(&state, &auth_user, instance_id).await?;
    state.file.set_instance_files(id, into_set_files(payload)?).await?;
    Ok(http::StatusCode::NO_CONTENT)
}

/// Ключ Права: instance.update
async fn remove_instance_file(
    Path(instance_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Query(query): Query<BuildPathQuery>,
) -> AppResult<http::StatusCode> {
    let id = require_instance_update(&state, &auth_user, instance_id).await?;
    state.file.remove_instance_file(id, &BuildPath::try_from(query.path)?).await?;
    Ok(http::StatusCode::NO_CONTENT)
}

/// Ключ Права: configuration.update
async fn list_configuration_files(
    Path(config_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<ConfigurationFilesResponse>> {
    let config = require_configuration_update(&state, &auth_user, config_id).await?;
    let shared = state.file.instance_files(config.instance_id).await?;
    let overrides = state.file.configuration_overrides(config.id).await?;
    Ok(Json(ConfigurationFilesResponse {
        shared: shared.into_iter().map(Into::into).collect(),
        overrides: overrides.into_iter().map(Into::into).collect(),
    }))
}

/// Ключ Права: configuration.update
async fn set_configuration_files(
    Path(config_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<SetBuildFilesRequest>,
) -> AppResult<http::StatusCode> {
    let config = require_configuration_update(&state, &auth_user, config_id).await?;
    state.file.set_configuration_files(config.id, into_set_files(payload)?).await?;
    Ok(http::StatusCode::NO_CONTENT)
}

/// Возвращает общий файл сборки по этому пути, если он есть.
///
/// Ключ Права: configuration.update
async fn remove_configuration_file(
    Path(config_id): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Query(query): Query<BuildPathQuery>,
) -> AppResult<http::StatusCode> {
    let config = require_configuration_update(&state, &auth_user, config_id).await?;
    state
        .file
        .remove_configuration_file(config.id, &BuildPath::try_from(query.path)?)
        .await?;
    Ok(http::StatusCode::NO_CONTENT)
}

///////////////////
// SETTINGS
///////////////////

/// Ключ Права: settings.instance_path.update
async fn set_instance_path(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(request): Json<InstancePathRequest>,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("settings.instance_path")?,
            ResourceAction::Update,
            &ContextSet::empty(),
        )
        .await?;

    state.settings.set_instance_path(&request.path).await?;
    Ok(http::StatusCode::OK)
}

/// Ключ Права: settings.instance_path.delete
async fn remove_instance_path(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("settings.instance_path")?,
            ResourceAction::Delete,
            &ContextSet::empty(),
        )
        .await?;

    state.settings.remove_instance_path().await?;
    Ok(http::StatusCode::OK)
}

///////////////////
// GROUPS
///////////////////

/// Ключ Права: group.create
/// Вес новой группы не может быть >= веса создателя — иначе writer с правом
/// group.create мог бы создать себе группу тяжелее admin.
async fn create_group(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<NewGroupRequest>,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group")?,
            ResourceAction::Create,
            &ContextSet::empty(),
        )
        .await?;

    let name = parse_group_name(&payload.name)?;
    let weight = GroupWeight::new(payload.weight)?;

    require_actor_outweighs(&state, user_id.into(), weight, "create").await?;

    state.perms_admin.create_group(&name, weight).await?;

    Ok(http::StatusCode::CREATED)
}

/// Ключ Права: group.delete
async fn delete_group(
    State(state): State<Arc<AppState>>,
    Path(group_name): Path<String>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group")?,
            ResourceAction::Delete,
            &ContextSet::empty(),
        )
        .await?;

    let name = parse_group_name(&group_name)?;
    require_actor_outweighs_group(&state, user_id.into(), &name, "delete").await?;
    state.perms_admin.delete_group(&name).await?;

    Ok(http::StatusCode::NO_CONTENT)
}

/// Ключ Права: group.weight.update
async fn update_group_weight(
    State(state): State<Arc<AppState>>,
    Path(group_name): Path<String>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<UpdateGroupWeightRequest>,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group.weight")?,
            ResourceAction::Update,
            &ContextSet::empty(),
        )
        .await?;

    let name = parse_group_name(&group_name)?;
    let weight = GroupWeight::new(payload.weight)?;
    // текущий вес: иначе admin понизил бы owner и получил власть над ней
    require_actor_outweighs_group(&state, user_id.into(), &name, "change weight of").await?;
    require_actor_outweighs(&state, user_id.into(), weight, "assign").await?;
    state.perms_admin.update_group_weight(&name, weight).await?;

    Ok(http::StatusCode::OK)
}

/// Ключ Права: group.permissions.update
async fn update_group_permissions(
    State(state): State<Arc<AppState>>,
    Path(group_name): Path<String>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<UpdateGroupPermissionsRequest>,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group.permissions")?,
            ResourceAction::Update,
            &ContextSet::empty(),
        )
        .await?;

    let name = parse_group_name(&group_name)?;
    require_actor_outweighs_group(&state, user_id.into(), &name, "modify permissions of").await?;

    // защита от эскалации: actor не может выдать группе право, которым
    // сам не обладает — иначе group.permissions.update само по себе
    // становится обходом всей RBAC-модели
    for grant in &payload.grant {
        if grant.allow {
            let key = parse_permission_key(&grant.key)?;
            let has_it = state
                .perms
                .service()
                .check(user_id.into(), &key, &ContextSet::empty())
                .await;
            if !has_it {
                return Err(AppError::Forbidden(format!(
                    "cannot grant permission '{}' you do not hold yourself",
                    grant.key
                )));
            }
        }
    }

    for grant in payload.grant {
        let key = parse_permission_key(&grant.key)?;
        let value = NodeValue::from(grant.allow);
        state
            .perms_admin
            .set_group_permission(&name, &key, value, &ContextSet::empty())
            .await?;
    }

    for raw_key in payload.revoke {
        let key = parse_permission_key(&raw_key)?;
        state
            .perms_admin
            .revoke_group_permission(&name, &key)
            .await?;
    }

    Ok(http::StatusCode::OK)
}

/// Ключ Права: group.parents.update
async fn add_group_parent(
    State(state): State<Arc<AppState>>,
    Path(group_name): Path<String>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<AddGroupParentRequest>,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group.parents")?,
            ResourceAction::Update,
            &ContextSet::empty(),
        )
        .await?;

    let group = parse_group_name(&group_name)?;
    let parent = parse_group_name(&payload.parent)?;
    require_actor_outweighs_group(&state, user_id.into(), &group, "modify inheritance of").await?;
    require_actor_outweighs_group(&state, user_id.into(), &parent, "attach as parent").await?;
    state
        .perms_admin
        .add_group_parent(&group, &parent, &ContextSet::empty())
        .await?;

    Ok(http::StatusCode::OK)
}

/// Ключ Права: group.parents.update
async fn remove_group_parent(
    State(state): State<Arc<AppState>>,
    Path((group_name, parent_name)): Path<(String, String)>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group.parents")?,
            ResourceAction::Update,
            &ContextSet::empty(),
        )
        .await?;

    let group = parse_group_name(&group_name)?;
    let parent = parse_group_name(&parent_name)?;
    require_actor_outweighs_group(&state, user_id.into(), &group, "modify inheritance of").await?;
    state
        .perms_admin
        .remove_group_parent(&group, &parent)
        .await?;

    Ok(http::StatusCode::OK)
}

/// Ключ Права: group.members.create
async fn add_group_member(
    State(state): State<Arc<AppState>>,
    Path(group_name): Path<String>,
    auth_user: AuthenticatedUser,
    Json(payload): Json<AddGroupMemberRequest>,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group.members")?,
            ResourceAction::Create,
            &ContextSet::empty(),
        )
        .await?;

    let name = parse_group_name(&group_name)?;
    let target_user_id = payload.user_id.into();

    // ранг: actor должен быть выше самого target-пользователя
    require_outranks(
        state.perms.service().store().as_ref(),
        user_id.into(),
        target_user_id,
    )
    .await?;

    // вес: actor не может выдать группу тяжелее или равную своей — иначе
    // добавление в группу становится обходным способом само-повышения
    require_actor_outweighs_group(&state, user_id.into(), &name, "grant").await?;

    let expires_at = payload.expires_at.map(NodeExpiry::new);
    state
        .perms_admin
        .add_user_to_group(target_user_id, &name, &ContextSet::empty(), expires_at)
        .await?;

    Ok(http::StatusCode::CREATED)
}

/// Ключ Права: group.members.delete
async fn remove_group_member(
    State(state): State<Arc<AppState>>,
    Path((group_name, target_user_id)): Path<(String, Uuid)>,
    auth_user: AuthenticatedUser,
) -> AppResult<http::StatusCode> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group.members")?,
            ResourceAction::Delete,
            &ContextSet::empty(),
        )
        .await?;

    let name = parse_group_name(&group_name)?;
    let target_user_id = target_user_id.into();

    require_outranks(
        state.perms.service().store().as_ref(),
        user_id.into(),
        target_user_id,
    )
    .await?;
    require_actor_outweighs_group(&state, user_id.into(), &name, "revoke").await?;

    state
        .perms_admin
        .remove_user_from_group(target_user_id, &name)
        .await?;

    Ok(http::StatusCode::NO_CONTENT)
}
///////////////////

///////////////////
// GROUPS — read path через GroupDirectory
///////////////////
/// Ключ Права: group.list
async fn list_groups(
    State(state): State<Arc<AppState>>,
    auth_user: AuthenticatedUser,
    Query(query): Query<ListGroupsQuery>,
) -> AppResult<Json<Vec<GroupSummaryResponse>>> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group")?,
            ResourceAction::List,
            &ContextSet::empty(),
        )
        .await?;

    let groups = state
        .group_read
        .list_groups(GroupListQuery {
            limit: query.limit,
            offset: query.offset,
        })
        .await?;

    Ok(Json(
        groups
            .into_iter()
            .map(|g| GroupSummaryResponse {
                name: g.name.as_str().to_string(),
                weight: g.weight.get(),
            })
            .collect(),
    ))
}

/// Ключ Права: group.get
async fn get_group(
    State(state): State<Arc<AppState>>,
    Path(group_name): Path<String>,
    auth_user: AuthenticatedUser,
) -> AppResult<Json<GetGroupResponse>> {
    let user_id = auth_user.id;

    state
        .perms
        .require_action(
            user_id.into(),
            &ResourceType::try_from("group")?,
            ResourceAction::Get,
            &ContextSet::empty(),
        )
        .await?;

    let name = parse_group_name(&group_name)?;

    let details = state
        .group_read
        .get_group_details(&name)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("group {group_name}")))?;

    Ok(Json(GetGroupResponse {
        name: details.summary.name.as_str().to_string(),
        weight: details.summary.weight.get(),
        permissions: details
            .permissions
            .iter()
            .map(GroupPermissionResponse::from)
            .collect(),
        members: details.members.into_iter().map(Uuid::from).collect(),
        parents: details
            .parents
            .into_iter()
            .map(|p| p.as_str().to_string())
            .collect(),
    }))
}
///////////////////

///////////////////
// UTIL FUNCTIONS FOR API
///////////////////

/// Проверяет, что вес группы `target` строго меньше веса самого тяжёлого
/// ранга actor'а — общее правило для всех операций над существующей группой
/// (delete, изменение веса/прав/наследования/участников): actor не должен
/// мочь трогать группу тяжелее или равную себе.
///
/// `action` — что именно запрещено, для текста ошибки (например
/// "delete", "modify permissions of", "modify inheritance of").
async fn require_actor_outweighs_group(
    state: &AppState,
    user_id: PermsUserId,
    target: &GroupName,
    action: &str,
) -> AppResult<()> {
    let target_weight = state
        .group_read
        .get_group_details(target)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("group {}", target.as_str())))?
        .summary
        .weight;

    let actor_weight = state
        .perms
        .service()
        .store()
        .max_group_weight(user_id)
        .await?;

    if target_weight >= actor_weight {
        return Err(AppError::Forbidden(format!(
            "cannot {action} a group with weight equal to or higher than your own"
        )));
    }

    Ok(())
}

/// То же самое, но когда сравниваемый вес уже на руках (создание группы,
/// присвоение нового веса) — без похода в group_read за существующей записью.
async fn require_actor_outweighs(
    state: &AppState,
    user_id: PermsUserId,
    weight: GroupWeight,
    action: &str,
) -> AppResult<()> {
    let actor_weight = state
        .perms
        .service()
        .store()
        .max_group_weight(user_id)
        .await?;

    if weight >= actor_weight {
        return Err(AppError::Forbidden(format!(
            "cannot {action} a group with weight equal to or higher than your own"
        )));
    }

    Ok(())
}

fn with_session_cookies(
    jar: CookieJar,
    state: &AppState,
    tokens: &SessionTokensResponse,
) -> CookieJar {
    let refresh_token_cookie = Cookie::build((REFRESH_TOKEN_COOKIE, tokens.refresh_token.clone()))
        .http_only(true)
        .same_site(SameSite::Strict)
        .secure(state.secure_cookies)
        .path("/")
        .build();

    let refresh_token_id_cookie =
        Cookie::build((REFRESH_TOKEN_ID_COOKIE, tokens.refresh_token_id.to_string()))
            .http_only(true)
            .same_site(SameSite::Strict)
            .secure(state.secure_cookies)
            .path("/")
            .build();

    jar.add(refresh_token_cookie).add(refresh_token_id_cookie)
}

fn clear_session_cookies(jar: CookieJar, state: &AppState) -> CookieJar {
    let refresh_token_cookie = Cookie::build((REFRESH_TOKEN_COOKIE, ""))
        .http_only(true)
        .same_site(SameSite::Strict)
        .secure(state.secure_cookies)
        .path("/")
        .build();

    let refresh_token_id_cookie = Cookie::build((REFRESH_TOKEN_ID_COOKIE, ""))
        .http_only(true)
        .same_site(SameSite::Strict)
        .secure(state.secure_cookies)
        .path("/")
        .build();

    jar.remove(refresh_token_cookie)
        .remove(refresh_token_id_cookie)
}

fn parse_group_name(raw: &str) -> AppResult<GroupName> {
    Ok(GroupName::try_from(raw)?)
}

fn parse_permission_key(raw: &str) -> AppResult<PermissionKey> {
    Ok(PermissionKey::try_from(raw).map_err(PermissionError::from)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_state;
    use rumary_dto::domain::perms::value_object::resource::ResourceId;
    use rumary_dto::domain::perms::{AccessMode, ResourceRef};

    const PASSWORD: &str = "Str0ng-Passw0rd!";

    async fn new_user(state: &AppState, group: &str) -> (AuthenticatedUser, String) {
        let login = format!("u{}", &Uuid::new_v4().simple().to_string()[..12]);
        let tokens = state
            .auth
            .register(RegisterRequest {
                nickname: login.clone(),
                login: login.clone(),
                password: PASSWORD.to_string(),
            })
            .await
            .expect("register");
        let user = state
            .auth
            .authenticate_access_token(&tokens.access_token)
            .await
            .expect("authenticate");
        state
            .perms_admin
            .add_user_to_group(
                user.id.into(),
                &parse_group_name(group).unwrap(),
                &ContextSet::empty(),
                None,
            )
            .await
            .expect("add to group");
        // как в обработчике `register`: доступ к собственному профилю
        let profile = state.user_profile.get(user.id).await.expect("load profile");
        state
            .perms
            .register_created_resource(user.id.into(), &profile.resource_ref().unwrap(), &[])
            .await
            .expect("grant own profile");
        (user, login)
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn totp_login_requires_password_ticket() {
        let (state, pool) = test_state().await;
        let (user, login) = new_user(&state, "user").await;
        let totp = state.totp.enable_for_user(user.id).await.unwrap();
        let code = || totp.generate_current().to_string();
        state
            .totp
            .confirm_for_user(user.id, code().try_into().unwrap())
            .await
            .unwrap();

        let ticket = async || {
            let payload = LoginRequest {
                login: login.clone(),
                password: PASSWORD.to_string(),
            };
            match state.auth.login(payload, &state.totp).await.unwrap() {
                LoginOutcome::TotpRequired(response) => response.totp_ticket,
                LoginOutcome::Tokens(_) => panic!("totp must be required"),
            }
        };
        // confirm уже израсходовал текущий шаг, повторный код иначе отклонят
        let reset_step = async || {
            sqlx::query("UPDATE user_totp SET step = 0 WHERE user_id = $1")
                .bind(*user.id)
                .execute(&pool)
                .await
                .unwrap();
        };
        let verify = async |totp_ticket: String, totp_code: String| {
            let payload = TotpLoginRequest { totp_ticket, totp_code };
            state.auth.verify_totp(payload, &state.totp).await
        };

        // верный код без проверенного пароля ничего не даёт
        reset_step().await;
        assert!(matches!(
            verify(user.id.to_string(), code()).await,
            Err(AppError::Unauthorized(_))
        ));

        let valid_ticket = ticket().await;
        // билет не заменяет access-токен, и наоборот
        assert!(state.auth.authenticate_access_token(&valid_ticket).await.is_err());
        let ws_ticket = state.auth.issue_ws_ticket(user.id).await.unwrap().ws_ticket;
        assert!(state.auth.authenticate_access_token(&ws_ticket).await.is_err());
        assert!(verify(ws_ticket, code()).await.is_err());

        let tokens = verify(valid_ticket, code()).await.expect("ticket and code are valid");
        assert!(verify(tokens.access_token, code()).await.is_err());

        // после пяти неудач не помогает и верный код
        let ticket = ticket().await;
        let wrong = if code() == "000000" { "000001" } else { "000000" };
        for _ in 0..5 {
            assert!(verify(ticket.clone(), wrong.to_string()).await.is_err());
        }
        reset_step().await;
        assert!(verify(ticket, code()).await.is_err());
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn admin_cannot_change_weight_of_heavier_group() {
        let (state, _) = test_state().await;
        let (admin, _) = new_user(&state, "admin").await;
        let set_weight = async |group: &str, weight: i32| {
            update_group_weight(
                State(state.clone()),
                Path(group.to_string()),
                admin.clone(),
                Json(UpdateGroupWeightRequest { weight }),
            )
            .await
        };

        for group in ["owner", "admin"] {
            assert!(matches!(set_weight(group, 1).await, Err(AppError::Forbidden(_))));
        }
        // группу легче своей менять по-прежнему можно
        assert!(set_weight("moder", 10).await.is_ok());
        assert!(matches!(set_weight("moder", 20).await, Err(AppError::Forbidden(_))));
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn deleting_another_user_requires_higher_rank() {
        let (state, _) = test_state().await;
        let (admin, _) = new_user(&state, "admin").await;
        let (peer, _) = new_user(&state, "admin").await;
        let (owner, _) = new_user(&state, "owner").await;
        let (user, _) = new_user(&state, "user").await;
        let delete = async |actor: &AuthenticatedUser, target: &AuthenticatedUser| {
            delete_user(State(state.clone()), actor.clone(), Path(*target.id)).await
        };

        for target in [&owner, &peer] {
            assert!(matches!(delete(&admin, target).await, Err(AppError::Forbidden(_))));
            assert!(state.user_profile.get(target.id).await.is_ok());
        }
        assert!(delete(&admin, &user).await.is_ok());
        assert!(state.user_profile.get(user.id).await.is_err());

        assert!(delete(&owner, &peer).await.is_ok());
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn refresh_rotates_session() {
        let (state, _) = test_state().await;
        let (user, login) = new_user(&state, "user").await;
        let payload = LoginRequest { login, password: PASSWORD.to_string() };
        let LoginOutcome::Tokens(tokens) = state.auth.login(payload, &state.totp).await.unwrap()
        else {
            panic!("totp is not enabled");
        };
        let old_jar = with_session_cookies(CookieJar::new(), &state, &tokens);

        let forged = old_jar.clone().add(Cookie::new(REFRESH_TOKEN_COOKIE, "forged"));
        assert!(matches!(
            refresh(State(state.clone()), forged).await,
            Err(AppError::Unauthorized(_))
        ));

        let (new_jar, Json(response)) = refresh(State(state.clone()), old_jar.clone())
            .await
            .expect("valid refresh token");
        let refreshed = state
            .auth
            .authenticate_access_token(&response.access_token)
            .await
            .unwrap();
        assert_eq!(refreshed.id, user.id);

        // старый токен погашен, новый работает
        assert!(refresh(State(state.clone()), old_jar).await.is_err());
        assert!(refresh(State(state.clone()), new_jar).await.is_ok());
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn login_does_not_reveal_whether_user_exists() {
        let (state, _) = test_state().await;
        let (_, login) = new_user(&state, "user").await;
        let attempt = async |login: &str| {
            let payload = LoginRequest { login: login.to_string(), password: "wrong".to_string() };
            let started = std::time::Instant::now();
            let error = state.auth.login(payload, &state.totp).await.err().expect("must fail");
            assert!(matches!(error, AppError::Unauthorized(_)));
            (error.to_string(), started.elapsed())
        };

        // первый вызов создаёт запасной хеш
        attempt("unknown_user").await;
        let (unknown, unknown_time) = attempt("unknown_user").await;
        let (existing, existing_time) = attempt(&login).await;
        assert_eq!(unknown, existing);
        // без проверки bcrypt ответ был бы быстрее на порядки
        assert!(unknown_time * 4 > existing_time, "{unknown_time:?} vs {existing_time:?}");
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn wrong_totp_code_in_setup_is_forbidden() {
        let (state, _) = test_state().await;
        let (user, _) = new_user(&state, "user").await;
        let totp = state.totp.enable_for_user(user.id).await.unwrap();
        let wrong = if totp.check_current("000000").is_some() { "000001" } else { "000000" };
        let code: TotpCode = wrong.to_string().try_into().unwrap();

        assert!(matches!(
            state.totp.confirm_for_user(user.id, code).await,
            Err(AppError::Forbidden(_))
        ));
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn deleting_own_account_requires_password() {
        let (state, _) = test_state().await;

        for group in ["user", "owner"] {
            let (user, _) = new_user(&state, group).await;
            let delete_self = async |password: &str| {
                let payload = DeleteMeRequest { password: password.to_string() };
                delete_me(State(state.clone()), CookieJar::new(), user.clone(), Json(payload)).await
            };

            // общий маршрут пароль не спрашивает, поэтому себя через него не удалить
            assert!(matches!(
                delete_user(State(state.clone()), user.clone(), Path(*user.id)).await,
                Err(AppError::Forbidden(_))
            ));
            assert!(matches!(delete_self("wrong").await, Err(AppError::Forbidden(_))));
            assert!(state.user_profile.get(user.id).await.is_ok());

            assert!(delete_self(PASSWORD).await.is_ok());
            assert!(state.user_profile.get(user.id).await.is_err());
        }
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn acl_distinguishes_read_and_write() {
        let (state, _) = test_state().await;
        let (author, _) = new_user(&state, "user").await;
        let (reader, _) = new_user(&state, "user").await;

        // право роли на update без bypass_acl: решает именно ACL
        for user in [&author, &reader] {
            state
                .perms_admin
                .set_user_permission(
                    user.id.into(),
                    &parse_permission_key("configuration.update").unwrap(),
                    NodeValue::Allow,
                    &ContextSet::empty(),
                    None,
                )
                .await
                .unwrap();
        }

        let can = async |user: &AuthenticatedUser, resource: &ResourceRef, action, is_public| {
            state
                .perms
                .can_access_resource(user.id.into(), resource, action, is_public, &ContextSet::empty())
                .await
        };
        let (get, update) = (ResourceAction::Get, ResourceAction::Update);

        let targets = [
            ShareTarget::Users(vec![reader.id.into()]),
            ShareTarget::Role(parse_group_name("user").unwrap()),
            ShareTarget::MinRank(GroupWeight::new(0).unwrap()),
        ];
        for target in targets {
            let resource = ResourceRef::new(
                ResourceType::try_from("configuration").unwrap(),
                ResourceId::from(Uuid::new_v4()),
            );
            state
                .perms
                .register_created_resource(author.id.into(), &resource, &[])
                .await
                .unwrap();
            assert!(can(&author, &resource, update, false).await);
            assert!(!can(&reader, &resource, get, false).await);
            // публичность открывает чтение, но не запись
            assert!(can(&reader, &resource, get, true).await);
            assert!(!can(&reader, &resource, update, true).await);

            let share = async |mode| {
                state
                    .perms
                    .share_resource(author.id.into(), &resource, &target, mode)
                    .await
                    .unwrap();
            };
            share(AccessMode::ReadOnly).await;
            assert!(can(&reader, &resource, get, false).await);
            assert!(!can(&reader, &resource, update, false).await);

            share(AccessMode::ReadWrite).await;
            assert!(can(&reader, &resource, update, false).await);
        }
    }

    // ---- Хранилище файлов: настоящий HTTP-сервер поверх тестовой БД ----

    /// Своя папка вместо общей строки `settings`: тесты идут параллельно.
    struct FixedDir(std::path::PathBuf);

    #[async_trait::async_trait]
    impl crate::repo::repository::SettingsRepository for FixedDir {
        type Error = AppError;
        async fn save_instance_dir_path(&self, _: &std::path::Path) -> AppResult<()> {
            unreachable!()
        }
        async fn get_instances_dir_path(&self) -> AppResult<std::path::PathBuf> {
            Ok(self.0.clone())
        }
        async fn delete_instances_dir_path(&self) -> AppResult<std::path::PathBuf> {
            unreachable!()
        }
    }

    impl Drop for FixedDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Server {
        state: Arc<AppState>,
        root: std::path::PathBuf,
        url: String,
        http: reqwest::Client,
    }

    impl Server {
        async fn start() -> Self {
            let (state, pool) = test_state().await;
            let root = std::env::temp_dir().join(format!("rumary-files-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let mut state = (*state).clone();
            let repo = Arc::new(crate::repo::db::PostgresRepo::from_pool(pool));
            state.file = Arc::new(crate::service::file::FileService::new(
                repo.clone(),
                Arc::new(FixedDir(root.clone())),
            ));
            state.launcher = Arc::new(crate::service::launcher::LauncherService::new(
                repo,
                state.file.clone(),
            ));
            let state = Arc::new(state);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let router = build_router(state.clone());
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            Self { state, root, url, http: reqwest::Client::new() }
        }

        async fn token(&self, group: &str) -> String {
            let (_, login) = new_user(&self.state, group).await;
            let payload = LoginRequest { login, password: PASSWORD.to_string() };
            match self.state.auth.login(payload, &self.state.totp).await.unwrap() {
                LoginOutcome::Tokens(tokens) => tokens.access_token,
                LoginOutcome::TotpRequired(_) => unreachable!(),
            }
        }

        fn request(&self, method: &str, path: &str, token: &str) -> reqwest::RequestBuilder {
            let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
            self.http.request(method, format!("{}{path}", self.url)).bearer_auth(token)
        }

        async fn status(&self, method: &str, path: &str, token: &str, body: serde_json::Value) -> u16 {
            let request = self.request(method, path, token);
            let request = if body.is_null() { request } else { request.json(&body) };
            request.send().await.unwrap().status().as_u16()
        }

        async fn json(&self, path: &str, token: &str) -> serde_json::Value {
            let response = self.request("GET", path, token).send().await.unwrap();
            assert_eq!(response.status(), 200, "{path}");
            response.json().await.unwrap()
        }

        async fn upload(&self, name: &str, content: &str, token: &str) -> (u16, serde_json::Value) {
            let response = self
                .request("POST", &format!("/api/v1/files?name={name}"), token)
                .body(content.to_string())
                .send()
                .await
                .unwrap();
            (response.status().as_u16(), response.json().await.unwrap())
        }

        fn object_count(&self) -> usize {
            let Ok(dirs) = std::fs::read_dir(self.root.join("objects")) else { return 0 };
            dirs.map(|dir| std::fs::read_dir(dir.unwrap().path()).unwrap().count()).sum()
        }

        /// Сборка с двумя публичными конфигурациями: `(instance, [low, high])`.
        async fn build(&self, token: &str) -> (String, Vec<String>) {
            let dir = Uuid::new_v4().to_string();
            let body = json!({
                "icon": "https://example.com/i.png", "dir_name": dir, "display_name": "SMP",
                "version": "1.21.1", "description": "test", "loader": "fabric",
                "loader_version": "0.16.0", "is_public": true, "share_with": []
            });
            assert_eq!(self.status("POST", "/api/v1/instance", token, body).await, 201);
            let instances = self.json("/api/v1/instances", token).await;
            let find = |items: &serde_json::Value, dir: &str| {
                let item = items.as_array().unwrap().iter().find(|i| i["dir_name"] == dir);
                item.unwrap()["id"].as_str().unwrap().to_string()
            };
            let instance = find(&instances, &dir);
            for name in ["low", "high"] {
                let body = json!({
                    "icon": "https://example.com/i.png", "dir_name": name, "display_name": name,
                    "instance_id": instance, "is_public": true, "share_with": []
                });
                assert_eq!(self.status("POST", "/api/v1/configuration", token, body).await, 201);
            }
            let path = format!("/api/v1/instance/{instance}/configurations");
            let configs = self.json(&path, token).await;
            let ids = ["low", "high"].map(|name| find(&configs, name)).to_vec();
            (instance, ids)
        }
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn launcher_releases_are_public_but_published_by_admins() {
        use sha2::{Digest, Sha256};
        let server = Server::start().await;
        let (admin, player) = (server.token("admin").await, server.token("user").await);
        // Имя платформы случайное: база общая с другими тестами.
        let os = format!("os{}", &Uuid::new_v4().simple().to_string()[..12]);
        let platform = format!("{os}-x86_64");
        let path = |version: &str| format!("/api/v1/launcher/releases/{platform}/{version}");
        let publish = async |version: &str, content: &str, token: &str, name: &str, hash: Option<String>| {
            let hash = hash.unwrap_or_else(|| hex::encode(Sha256::digest(content)));
            let signature = "ab".repeat(64);
            let query = format!("file_name={name}&sha256={hash}&signature={signature}");
            let request = server.request("POST", &format!("{}?{query}", path(version)), token);
            request.body(content.to_string()).send().await.unwrap().status().as_u16()
        };
        let salt = Uuid::new_v4().to_string();
        let (old, new) = (format!("old {salt}"), format!("new {salt}"));

        assert_eq!(publish("1.9.0", &old, &player, "l.exe", None).await, 403);
        assert_eq!(publish("1.9.0", &old, &admin, "l.exe", Some("0".repeat(64))).await, 400);
        assert_eq!(publish("1.9", &old, &admin, "l.exe", None).await, 400);
        assert_eq!(publish("1.9.0", &old, &admin, "a%22b.exe", None).await, 400);
        assert_eq!(publish("1.9.0", &old, &admin, "l.exe", None).await, 200);
        assert_eq!(publish("1.10.0", &new, &admin, "l.exe", None).await, 200);
        // повтор с тем же файлом не ошибка, с другим — конфликт
        assert_eq!(publish("1.10.0", &new, &admin, "l.exe", None).await, 200);
        assert_eq!(publish("1.10.0", &old, &admin, "l.exe", None).await, 409);

        // без входа; 1.10 новее 1.9
        let list = server.http.get(format!("{}/api/v1/launcher/releases", server.url));
        let list: Vec<LauncherReleaseResponse> = list.send().await.unwrap().json().await.unwrap();
        let own: Vec<_> = list.iter().filter(|release| release.platform == platform).collect();
        let versions: Vec<_> = own.iter().map(|release| release.version.as_str()).collect();
        assert_eq!(versions, ["1.10.0", "1.9.0"]);
        let file = server.http.get(format!("{}{}", server.url, own[0].url)).send().await.unwrap();
        assert_eq!(file.headers()["content-disposition"], "attachment; filename=\"l.exe\"");
        assert_eq!(file.text().await.unwrap(), new);

        // файл выпуска нельзя удалить из хранилища, пока есть выпуск
        let stored = format!("/api/v1/files/{}", own[0].sha256);
        assert_eq!(server.status("DELETE", &stored, &admin, json!(null)).await, 409);
        assert_eq!(server.status("DELETE", &path("1.10.0"), &player, json!(null)).await, 403);
        assert_eq!(server.status("DELETE", &path("1.10.0"), &admin, json!(null)).await, 204);
        assert_eq!(server.status("GET", &path("1.10.0"), &admin, json!(null)).await, 404);
        assert_eq!(server.status("DELETE", &stored, &admin, json!(null)).await, 204);
    }

    /// Лаунчер передаёт отсюда ник и id в игру, поэтому они нужны и обычному игроку.
    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn profile_has_account_id_and_nickname() {
        let server = Server::start().await;
        let (user, login) = new_user(&server.state, "user").await;
        let payload = LoginRequest { login: login.clone(), password: PASSWORD.to_string() };
        let LoginOutcome::Tokens(tokens) =
            server.state.auth.login(payload, &server.state.totp).await.unwrap()
        else {
            unreachable!()
        };
        let profile = server.json("/api/v1/users/me", &tokens.access_token).await;
        let profile: ProfileResponse = serde_json::from_value(profile).unwrap();
        let stored = server.state.user_profile.get(user.id).await.unwrap();
        assert_eq!(profile.id, *user.id);
        assert_eq!(profile.login, login);
        assert_eq!(profile.nickname, stored.nickname.as_str());
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn builds_share_stored_files() {
        let server = Server::start().await;
        let admin = server.token("admin").await;
        let player = server.token("user").await;
        let salt = Uuid::new_v4();
        let content = |name: &str| format!("{name}-{salt}");

        // одинаковое содержимое хранится один раз
        let (status, sodium) = server.upload("sodium.jar", &content("sodium"), &admin).await;
        assert_eq!(status, 201);
        let (status, copy) = server.upload("other-name.jar", &content("sodium"), &admin).await;
        assert_eq!((status, &copy["sha256"]), (200, &sodium["sha256"]));
        assert_eq!(server.object_count(), 1);
        let (_, sodium2) = server.upload("sodium-2.jar", &content("sodium2"), &admin).await;
        let (_, shader) = server.upload("shader.zip", &content("shader"), &admin).await;
        let (_, options) = server.upload("options.txt", &content("options"), &admin).await;
        assert_eq!(server.upload("../evil.jar", "x", &admin).await.0, 400);
        assert_eq!(std::fs::read_dir(server.root.join("tmp")).unwrap().count(), 0);

        let (instance, configs) = server.build(&admin).await;
        let (low, high) = (&configs[0], &configs[1]);
        let shared_path = format!("/api/v1/instance/{instance}/files");
        let low_path = format!("/api/v1/configuration/{low}/files");
        let high_path = format!("/api/v1/configuration/{high}/files");
        let entry = |path: &str, file: &serde_json::Value, required: bool| {
            json!({"path": path, "sha256": file["sha256"], "required": required})
        };

        let shared = json!({"files": [
            entry("mods/sodium.jar", &sodium, true),
            entry("shaderpacks/мой шейдер [1].zip", &shader, false),
        ]});
        assert_eq!(server.status("PUT", &shared_path, &admin, shared).await, 204);
        // low исключает шейдер, high заменяет мод и добавляет файл; регистр пути не важен
        let overrides = json!({"files": [{"path": "SHADERPACKS/Мой шейдер [1].zip", "sha256": null}]});
        assert_eq!(server.status("PUT", &low_path, &admin, overrides).await, 204);
        let overrides = json!({"files": [
            entry("mods/Sodium.jar", &sodium2, true),
            entry("options.txt", &options, true),
        ]});
        assert_eq!(server.status("PUT", &high_path, &admin, overrides).await, 204);

        // игрок получает готовый список и скачивает по ссылкам из него
        let paths = |config: &serde_json::Value| {
            let mut paths: Vec<_> = config["files"].as_object().unwrap().keys().cloned().collect();
            paths.sort();
            paths
        };
        let low_config = server.json(&format!("/api/v1/configuration/{low}"), &player).await;
        assert_eq!(paths(&low_config), ["mods/sodium.jar"]);
        let high_config = server.json(&format!("/api/v1/configuration/{high}"), &player).await;
        assert_eq!(
            paths(&high_config),
            ["mods/Sodium.jar", "options.txt", "shaderpacks/мой шейдер [1].zip"]
        );
        assert_eq!(high_config["hard_dirs"], json!(["mods"]));
        assert_eq!(high_config["soft_dirs"], json!(["shaderpacks"]));
        assert_eq!(high_config["files"]["shaderpacks/мой шейдер [1].zip"]["type"], "optional");

        for (path, expected) in [
            ("mods/Sodium.jar", "sodium2"),
            ("options.txt", "options"),
            ("shaderpacks/мой шейдер [1].zip", "shader"),
        ] {
            let url = high_config["files"][path]["url"].as_str().unwrap();
            let response = server.request("GET", url, &player).send().await.unwrap();
            assert_eq!(response.status(), 200, "{url}");
            let etag = response.headers()["etag"].clone();
            assert_eq!(response.text().await.unwrap(), content(expected));
            let cached = server.request("GET", url, &player).header("if-none-match", etag);
            assert_eq!(cached.send().await.unwrap().status(), 304);
        }

        // чужого, исключённого и лежащего вне сборки не отдаём
        for path in ["shaderpacks/%D0%BC%D0%BE%D0%B9%20%D1%88%D0%B5%D0%B9%D0%B4%D0%B5%D1%80%20%5B1%5D.zip", "options.txt", "..%2F..%2Fetc%2Fpasswd"] {
            let url = format!("/api/v1/download/{low}/{path}");
            assert_eq!(server.status("GET", &url, &player, json!(null)).await, 404, "{url}");
        }

        // используемый файл удалить нельзя, свободный можно
        let file_path = |file: &serde_json::Value| format!("/api/v1/files/{}", file["sha256"].as_str().unwrap());
        assert_eq!(server.status("DELETE", &file_path(&options), &admin, json!(null)).await, 409);
        let remove = format!("{high_path}?path=options.txt");
        assert_eq!(server.status("DELETE", &remove, &admin, json!(null)).await, 204);
        let before = server.object_count();
        assert_eq!(server.status("DELETE", &file_path(&options), &admin, json!(null)).await, 204);
        assert_eq!(server.object_count(), before - 1);

        // общий файл исключить нельзя, неизвестный подключить нельзя
        let excluded = json!({"files": [{"path": "a.jar", "sha256": null}]});
        assert_eq!(server.status("PUT", &shared_path, &admin, excluded).await, 400);
        let unknown = json!({"files": [{"path": "a.jar", "sha256": "0".repeat(64)}]});
        assert_eq!(server.status("PUT", &shared_path, &admin, unknown).await, 404);

        // игрок не управляет хранилищем и составом
        assert_eq!(server.upload("a.jar", "x", &player).await.0, 403);
        for (method, path) in [
            ("GET", "/api/v1/files"),
            ("POST", "/api/v1/files/import"),
            ("DELETE", file_path(&sodium).as_str()),
            ("GET", shared_path.as_str()),
            ("GET", low_path.as_str()),
        ] {
            assert_eq!(server.status(method, path, &player, json!(null)).await, 403, "{method} {path}");
        }
        let change = json!({"files": [entry("mods/x.jar", &sodium, true)]});
        assert_eq!(server.status("PUT", &shared_path, &player, change.clone()).await, 403);
        assert_eq!(server.status("PUT", &low_path, &player, change).await, 403);
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn import_moves_settled_files_into_storage() {
        let server = Server::start().await;
        let admin = server.token("admin").await;
        let salt = Uuid::new_v4().to_string();
        let import = server.root.join("import");
        std::fs::create_dir_all(import.join("mods")).unwrap();
        std::fs::write(import.join("mods/a.jar"), &salt).unwrap();
        std::fs::write(import.join("b.jar"), &salt).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", import.join("link")).unwrap();

        let run = async || -> serde_json::Value {
            let response = server.request("POST", "/api/v1/files/import", &admin).send().await;
            response.unwrap().json().await.unwrap()
        };

        // только что записанные файлы могут ещё копироваться
        let report = run().await;
        assert_eq!(report["skipped"], json!(["b.jar", "mods/a.jar"]));
        assert_eq!(server.object_count(), 0);

        tokio::time::sleep(std::time::Duration::from_secs(12)).await;
        let report = run().await;
        assert_eq!(report["added"], json!(["b.jar"]));
        assert_eq!(report["duplicates"], json!(["mods/a.jar"]));
        assert_eq!(report["failed"], json!([]));
        assert_eq!(server.object_count(), 1);
        assert!(!import.join("b.jar").exists() && !import.join("mods/a.jar").exists());
    }
}
