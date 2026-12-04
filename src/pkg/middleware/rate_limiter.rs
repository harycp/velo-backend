//! L1 In-Memory Per-IP Rate Limiter (`governor`).
//! Protects both the Rust process and our 500k/month Upstash Free Tier quota by blocking floods in RAM (0 Redis commands).

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroU32,
    sync::Arc,
};

use axum::{
    extract::{ConnectInfo, Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use governor::{DefaultKeyedRateLimiter, Quota};

use crate::pkg::error::AppError;

#[derive(Clone)]
pub struct IpRateLimiter {
    inner: Arc<DefaultKeyedRateLimiter<IpAddr>>,
}

impl IpRateLimiter {
    #[must_use]
    pub fn per_minute(requests_per_minute: NonZeroU32) -> Self {
        let quota = Quota::per_minute(requests_per_minute);
        Self {
            inner: Arc::new(DefaultKeyedRateLimiter::keyed(quota)),
        }
    }

    pub fn check_ip(&self, ip: IpAddr) -> Result<(), AppError> {
        self.inner.check_key(&ip).map_err(|_| {
            AppError::rate_limited(
                "Terlalu banyak permintaan dalam waktu singkat, silakan tunggu beberapa detik",
            )
        })
    }
}

fn extract_client_ip(req: &Request) -> IpAddr {
    if let Some(connect_info) = req.extensions().get::<ConnectInfo<SocketAddr>>() {
        return connect_info.0.ip();
    }
    IpAddr::V4(Ipv4Addr::LOCALHOST)
}

pub async fn rate_limit_middleware(
    State(limiter): State<IpRateLimiter>,
    req: Request,
    next: Next,
) -> Response {
    let client_ip = extract_client_ip(&req);
    if let Err(err) = limiter.check_ip(client_ip) {
        return err.into_response();
    }
    next.run(req).await
}
