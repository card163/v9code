//! Controlling one device from another. `secure` is the encryption between them, `pipe` the tunnel
//! through the platform, `channel` the two together, `proto` what they say and `sync` how a
//! conversation is kept equal on both.

pub mod attachments;
pub mod channel;
use rustls::crypto::aws_lc_rs::default_provider as direct_provider;
pub mod direct;
pub mod manager;
pub mod pipe;
pub mod proto;
pub mod secure;
pub mod sync;

use serde_json::json;

use crate::account::{api_error, request};

/// A tunnel the platform made for this device to control another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    pub tunnel: String,
    /// The controlled device's key as the platform has it.
    pub peer_public_key: String,
}

/// Asks the platform for a tunnel to `to`; the platform tells that device. `Err` is a sentence for the user.
pub fn create_tunnel(base: &str, token: &str, to: &str, purpose: &str) -> Result<Created, String> {
    let reply = request(base, "POST", "/api/tunnels", Some(token), Some(&json!({ "to": to, "purpose": purpose })))?;
    if reply.status != 200 {
        return Err(api_error(&reply));
    }
    let field = |name: &str| reply.body[name].as_str().map(str::to_string);
    match (field("tunnel"), field("peer_public_key")) {
        (Some(tunnel), Some(peer_public_key)) => Ok(Created { tunnel, peer_public_key }),
        _ => Err(crate::i18n::tr("The platform sent an answer this version does not understand").to_string()),
    }
}

#[cfg(test)]
pub(crate) mod tests;
