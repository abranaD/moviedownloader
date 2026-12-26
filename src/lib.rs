pub mod api;
pub mod db;
pub mod download;
pub mod hls;
pub mod media;
pub mod policy;
pub mod providers;
pub mod recommend;
pub mod subs;

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
