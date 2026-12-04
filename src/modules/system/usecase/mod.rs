mod get_health;

#[derive(Debug, Clone)]
pub struct SystemUsecase {
    app_name: String,
    environment: String,
}

impl SystemUsecase {
    #[must_use]
    pub fn new(app_name: impl Into<String>, environment: impl Into<String>) -> Self {
        Self {
            app_name: app_name.into(),
            environment: environment.into(),
        }
    }
}
