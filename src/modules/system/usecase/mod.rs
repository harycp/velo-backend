mod get_health;
mod get_readiness;

use crate::modules::system::repository::SystemRepository;

#[derive(Clone)]
pub struct SystemUsecase {
    app_name: String,
    environment: String,
    repo: SystemRepository,
}

impl SystemUsecase {
    #[must_use]
    pub fn new(
        app_name: impl Into<String>,
        environment: impl Into<String>,
        repo: SystemRepository,
    ) -> Self {
        Self {
            app_name: app_name.into(),
            environment: environment.into(),
            repo,
        }
    }
}
