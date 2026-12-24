//! Data Access Object layer
//!
//! Database access operations for each domain

pub mod custom_icons;
pub mod failover;
pub mod mcp;
pub mod profiles;
pub mod prompts;
pub mod providers;
pub mod providers_seed;
pub mod proxy;
pub mod settings;
pub mod skills;
pub mod stream_check;
pub mod universal_providers;
pub mod usage_rollup;

// All DAO methods are provided through the Database impl, so they need no separate export
// Export FailoverQueueItem / Profile for external use
pub use failover::FailoverQueueItem;
pub use profiles::Profile;
