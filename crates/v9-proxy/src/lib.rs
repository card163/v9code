//! The V9 ACP proxy as a library, so tests (and the client's tests) can run one in-process.

pub mod collab;
pub mod config;
pub mod ext;
pub mod git;
pub mod relay;
pub mod terminal;

pub use config::{Agent, Config, Kind};
pub use relay::serve;

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { eprintln!("[v9-proxy] {}", format_args!($($t)*)) };
}
