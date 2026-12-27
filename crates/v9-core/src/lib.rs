//! Shared building blocks of V9 Code: the ACP (Agent Client Protocol) wire format,
//! an async JSON-RPC client, line transports (WebSocket and child-process stdio)
//! and the small helpers both the proxy and the client need.

pub mod line_queue;
pub mod acp;
pub mod client;
pub mod git;
pub mod link;
pub mod net;
pub mod rpc;
pub mod quota;
pub mod transport;

pub mod recovery;

pub mod cli;
pub mod cli_policy;
