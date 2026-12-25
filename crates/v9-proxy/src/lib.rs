//! The V9 ACP proxy as a library, so tests (and the client's tests) can run one in-process.

mod claude_usage;
mod codex_usage;
pub mod collab;
pub mod config;
pub mod fence;
pub mod files;
pub mod forget;
pub mod relay;
pub mod stats;
mod usage;
pub mod workspace;

pub use config::{Agent, Config, Kind};
pub use relay::serve;

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { eprintln!("[v9-proxy] {}", format_args!($($t)*)) };
}
