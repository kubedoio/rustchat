//! HTTP middleware for rustchat
//!
//! Provides cross-cutting concerns like rate limiting, authentication,
//! security headers, reliability patterns, and request correlation.

pub mod rate_limit;
pub mod reliability;
pub mod request_id;
pub mod security_headers;
pub mod terms_enforcement;

pub use rate_limit::*;
