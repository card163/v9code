//! An async ACP/JSON-RPC peer over a [`Lines`] transport: request/response matching
//! plus a channel for everything the other side initiates.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::rpc::{Msg, RpcError};
use crate::transport::Lines;

#[derive(Debug)]
pub enum Incoming {
    Notification { method: String, params: Value },
    Request { id: Value, method: String, params: Value },
    /// The transport ended; no further messages follow.
    Closed,
}

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, RpcError>>>>>;

#[derive(Clone)]
pub struct AcpClient {
    tx: crate::line_queue::LineSender,
    pending: Pending,
    next: Arc<AtomicI64>,
}

struct PendingRequest<'a> {
    pending: &'a Pending,
    key: String,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.key);
    }
}

impl AcpClient {
    pub fn new(lines: Lines) -> (AcpClient, mpsc::UnboundedReceiver<Incoming>) {
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let client = Self::with_handler(lines, move |event| {
            let _ = in_tx.send(event);
        });
        (client, in_rx)
    }

    /// Handle events inline before completing subsequent RPCs. Callbacks must
    /// not block or retain a strong reference to this client.
    pub fn with_handler(lines: Lines, mut handle: impl FnMut(Incoming) + Send + 'static) -> Self {
        let Lines { tx, mut rx } = lines;
        let pending: Pending = Default::default();
        let reader_pending = pending.clone();
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                let Ok(msg) = Msg::parse(&line) else { continue };
                match msg {
                    Msg::Response { id, result } => {
                        let waiter = reader_pending.lock().unwrap().remove(&id.to_string());
                        if let Some(w) = waiter {
                            let _ = w.send(result);
                        }
                    }
                    Msg::Request { id, method, params } => {
                        handle(Incoming::Request { id, method, params });
                    }
                    Msg::Notification { method, params } => {
                        handle(Incoming::Notification { method, params });
                    }
                }
            }
            for (_, w) in reader_pending.lock().unwrap().drain() {
                let _ = w.send(Err(RpcError::internal("the connection closed")));
            }
            handle(Incoming::Closed);
        });
        AcpClient { tx, pending, next: Arc::new(AtomicI64::new(1)) }
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = Value::from(self.next.fetch_add(1, Ordering::Relaxed));
        let (done_tx, done_rx) = oneshot::channel();
        let pending = PendingRequest { pending: &self.pending, key: id.to_string() };
        self.pending.lock().unwrap().insert(pending.key.clone(), done_tx);
        let line = Msg::Request { id: id.clone(), method: method.into(), params }.to_line();
        if self.tx.forward(line).await.is_err() {
            return Err(RpcError::internal("the connection closed"));
        }
        done_rx.await.unwrap_or_else(|_| Err(RpcError::internal("the connection closed")))
    }

    pub fn notify(&self, method: &str, params: Value) {
        let _ = self.tx.send(Msg::Notification { method: method.into(), params }.to_line());
    }

    pub fn respond(&self, id: Value, result: Result<Value, RpcError>) {
        let _ = self.tx.send(Msg::Response { id, result }.to_line());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::recovery::pair;

    #[tokio::test]
    async fn matches_responses_and_forwards_the_rest() {
        let (ours, mut theirs) = pair();
        let (client, mut incoming) = AcpClient::new(ours);
        let asking = tokio::spawn({
            let client = client.clone();
            async move { client.request("ping", json!({"n": 1})).await }
        });
        let line = theirs.rx.recv().await.unwrap();
        let Msg::Request { id, method, .. } = Msg::parse(&line).unwrap() else { panic!() };
        assert_eq!(method, "ping");
        theirs.tx.send(r#"{"method":"hello","params":{}}"#.into()).unwrap();
        theirs.tx.send(Msg::Response { id, result: Ok(json!("pong")) }.to_line()).unwrap();
        assert_eq!(asking.await.unwrap().unwrap(), json!("pong"));
        assert!(matches!(incoming.recv().await, Some(Incoming::Notification { .. })));
    }

    #[tokio::test]
    async fn closing_fails_pending_requests() {
        let (ours, theirs) = pair();
        let (client, mut incoming) = AcpClient::new(ours);
        let asking = tokio::spawn({
            let client = client.clone();
            async move { client.request("ping", Value::Null).await }
        });
        tokio::task::yield_now().await;
        drop(theirs);
        assert!(asking.await.unwrap().is_err());
        assert!(matches!(incoming.recv().await, Some(Incoming::Closed)));
    }
}
