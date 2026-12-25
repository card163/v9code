//! Which usage extension a local agent takes, and the session that answers it. The accounts live
//! on this host, so the client asks the proxy and never holds a login.

use serde_json::Value;
use v9_core::quota::{CLAUDE_USAGE, CODEX_USAGE};
use v9_core::rpc::RpcError;

pub(crate) enum Usage {
    Codex {
        program: String,
        session: crate::codex_usage::Session,
    },
    Claude(crate::claude_usage::Session),
}

impl Usage {
    pub(crate) fn for_agent(kind: &crate::Kind) -> Option<Usage> {
        if let Some(program) = crate::codex_usage::adapter(kind) {
            return Some(Usage::Codex {
                program: program.into(),
                session: Default::default(),
            });
        }
        crate::claude_usage::adapter(kind).then(|| Usage::Claude(Default::default()))
    }

    /// The method the client calls (`v9/codex_usage`, `v9/claude_usage`).
    pub(crate) fn method(&self) -> &'static str {
        match self {
            Usage::Codex { .. } => CODEX_USAGE,
            Usage::Claude(_) => CLAUDE_USAGE,
        }
    }

    pub(crate) async fn request(&mut self, params: Value) -> Result<Value, RpcError> {
        match self {
            Usage::Codex { program, session } => session.request(program, params).await,
            Usage::Claude(session) => session.request(params).await,
        }
    }
}
