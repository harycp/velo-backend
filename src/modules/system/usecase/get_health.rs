use crate::{
    domain::system::SystemHealthReport,
    modules::system::usecase::SystemUsecase,
    pkg::time::calendar::{format_iso_date, today_wib},
};

impl SystemUsecase {
    #[must_use]
    pub fn get_health(&self) -> SystemHealthReport {
        // 1. Resolve authoritative server calendar date in Asia/Jakarta (WIB)
        let current_wib_date = format_iso_date(today_wib());

        // 2. Assemble pure domain health report
        SystemHealthReport {
            service: self.app_name.clone(),
            environment: self.environment.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            timezone: "Asia/Jakarta".to_string(),
            server_date_wib: current_wib_date,
        }
    }
}
