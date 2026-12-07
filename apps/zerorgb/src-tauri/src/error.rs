//! Shared error helpers. Commands return `zerorgb_api::ApiError` (wire format `{code,message}`).

pub use zerorgb_api::ApiError;
use zerorgb_api::ErrorCode;

pub type Result<T> = std::result::Result<T, ApiError>;

pub fn internal(msg: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Internal, msg)
}
pub fn invalid(msg: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidArgument, msg)
}
pub fn not_found(msg: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::NotFound, msg)
}
