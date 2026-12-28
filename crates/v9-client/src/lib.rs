//! V9 Code desktop client: state and logic live here so they can be tested without a window.

pub mod account;
pub mod agenthttp;
pub mod agentterm;
pub mod appctl;
pub mod attach;
pub mod check;
pub mod code;
pub mod complete;
pub mod conn_store;
pub mod devices;
pub mod fingerprint;
pub mod diffview;
pub use v9_doc as doctext;
pub mod edit;
pub mod i18n;
pub mod icons;
pub mod local;
#[cfg(target_os = "macos")]
pub mod mac;

#[cfg(target_os = "macos")]
pub(crate) fn mac_helper() -> std::io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    if cfg!(test) {
        return Ok(env!("V9_HELPER_BUILD").into());
    }
    Ok(exe.with_file_name("v9-helper"))
}
pub mod model;
pub mod remote;
pub mod runtime;
pub mod skills;
pub mod scm;
mod seti_map;
pub mod store;
pub mod terminal;
pub mod update;
pub mod voice;
mod voice_note;
pub mod termview;
pub mod theme;
pub mod ui;

pub mod cli_install;
pub mod cli_manager;
pub mod cli_store;
pub mod contact_picker;
