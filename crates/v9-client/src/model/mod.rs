//! What the client remembers and how agent events change it.

use serde::{Deserialize, Serialize};
use v9_core::acp::{ChoiceKind, Choices, Update};
use v9_core::link::ProxyLink;

mod apply;
mod connection;
mod event;
mod item;
mod state;
mod terminal;
mod thread;
mod tool;
#[cfg(test)]
mod tests;

pub use self::{connection::*, event::*, item::*, state::*, terminal::*, thread::*, tool::*};

pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("{t:x}-{:x}", N.fetch_add(1, Ordering::Relaxed))
}
