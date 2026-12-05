use crate::{
    domain::{auth::UserProfileResponse, common::AuthenticatedUser},
    modules::auth::{ports::AuthStore, usecase::AuthUsecase},
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: AuthStore> AuthUsecase<R> {
    pub async fn get_me(&self, auth_user: &AuthenticatedUser) -> AppResult<UserProfileResponse> {
        // 1. Fetch fresh profile strictly by verified JWT user_id (Zero-Trust)
        let user = self
            .repo
            .find_user_by_id(auth_user.user_id)
            .await?
            .ok_or_else(|| {
                AppError::unauthorized(
                    ErrorReason::Unauthorized,
                    "Akun pengguna tidak ditemukan atau telah dihapus",
                )
            })?;

        // 2. Map domain entity to safe public profile DTO (password hash never exposed)
        Ok(UserProfileResponse::from(&user))
    }
}
