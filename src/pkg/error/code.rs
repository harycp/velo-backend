//! Standardized numeric HTTP/Application response codes.
//! Kept free of HTTP framework types so Domain and Usecase layers stay framework-agnostic.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum ResponseCode {
    Ok = 200,
    Created = 201,
    BadRequest = 400,
    Unauthorized = 401,
    Forbidden = 403,
    NotFound = 404,
    Conflict = 409,
    PayloadTooLarge = 413,
    UnprocessableEntity = 422,
    TooManyRequests = 429,
    InternalServerError = 500,
    ServiceUnavailable = 503,
}

impl ResponseCode {
    #[must_use]
    pub const fn as_u16(self) -> u16 {
        self as u16
    }
}
