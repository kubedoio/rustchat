pub mod capabilities;
pub mod emoji_data;
pub mod id;
pub mod mappers;
pub mod models;
pub mod posted;
pub mod props;

/// Compatibility baseline derived from `backend/compat/capabilities.json`.
pub use capabilities::mm_version;

pub use id::*;
