//! V9 Code desktop client: state and logic live here so they can be tested without a window.

pub mod agenthttp;
pub mod agentterm;
pub mod appctl;
pub mod attach;
pub mod check;
pub mod code;
pub mod complete;
pub mod devices;
pub mod diffview;
pub mod edit;
pub mod i18n;
pub mod icons;
pub mod local;
#[cfg(target_os = "macos")]
pub mod mac;
pub mod model;
pub mod runtime;
pub mod scm;
mod seti_map;
pub mod store;
pub mod terminal;
pub mod update;
pub mod voice;
pub mod termview;
pub mod theme;
pub mod ui;
