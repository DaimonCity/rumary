use crate::error::{AppError, AppResult};
use crate::repo::db::PostgresRepo;
use crate::repo::repository::{LauncherRelease, LauncherReleaseRepository, NewLauncherRelease};
use async_trait::async_trait;

#[async_trait]
impl LauncherReleaseRepository for PostgresRepo {
    type Error = AppError;

    async fn save_release(&self, release: NewLauncherRelease) -> AppResult<()> {
        let result = sqlx::query(
            "INSERT INTO launcher_releases (platform, version, file_name, sha256, signature)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (platform, version) DO UPDATE
             SET file_name = EXCLUDED.file_name, signature = EXCLUDED.signature
             WHERE launcher_releases.sha256 = EXCLUDED.sha256",
        )
        .bind(&release.platform)
        .bind(release.version.to_string())
        .bind(release.file_name)
        .bind(release.sha256.as_str())
        .bind(release.signature)
        .execute(&self.get_pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(AppError::Conflict(format!(
                "launcher {} for {} is already released with other content",
                release.version, release.platform
            )));
        }
        Ok(())
    }

    async fn list_releases(&self) -> AppResult<Vec<LauncherRelease>> {
        Ok(sqlx::query_as(
            "SELECT r.platform, r.version, r.file_name, r.sha256, s.size, r.signature, r.created_at
             FROM launcher_releases r JOIN stored_files s ON s.sha256 = r.sha256",
        )
        .fetch_all(&self.get_pool())
        .await?)
    }

    async fn delete_release(&self, platform: &str, version: &str) -> AppResult<()> {
        let result =
            sqlx::query("DELETE FROM launcher_releases WHERE platform = $1 AND version = $2")
                .bind(platform)
                .bind(version)
                .execute(&self.get_pool())
                .await?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound("launcher release".to_string()));
        }
        Ok(())
    }
}
