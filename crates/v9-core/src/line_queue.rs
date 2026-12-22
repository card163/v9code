//! Per-direction limits. Charge allocated capacity, including spare String storage.
//! A single larger frame may pass alone to preserve transport compatibility.
use std::{sync::Arc, time::Duration};
use tokio::sync::{mpsc, Notify, OwnedSemaphorePermit, Semaphore};

const MESSAGES: usize = 256;
const BYTES: usize = 16 << 20;
type Entry = (String, OwnedSemaphorePermit);

#[derive(Clone)]
pub struct LineSender {
    tx: mpsc::Sender<Entry>,
    budget: Arc<Semaphore>,
    abort: Arc<Notify>,
}

pub struct LineReceiver {
    rx: mpsc::Receiver<Entry>,
    abort: Arc<Notify>,
}

pub fn channel() -> (LineSender, LineReceiver) {
    let (tx, rx) = mpsc::channel(MESSAGES);
    let abort = Arc::new(Notify::new());
    let budget = Arc::new(Semaphore::new(BYTES));
    (
        LineSender {
            tx,
            budget,
            abort: abort.clone(),
        },
        LineReceiver { rx, abort },
    )
}

fn charge(line: &String) -> u32 {
    line.capacity().clamp(1, BYTES) as u32
}

impl LineSender {
    pub async fn closed(&self) {
        self.tx.closed().await;
    }

    // Both peers can be waiting for each other. Bound that wait like a socket write.
    #[allow(clippy::result_unit_err)]
    pub async fn forward(&self, line: String) -> Result<(), ()> {
        tokio::time::timeout(Duration::from_secs(12), async {
            let permit = self
                .budget
                .clone()
                .acquire_many_owned(charge(&line))
                .await
                .map_err(|_| ())?;
            self.tx.send((line, permit)).await.map_err(|_| ())
        })
        .await
        .map_err(|_| ())?
    }

    // Synchronous ACP callbacks cannot await capacity. Fail the stream on overload
    // so a missing response cannot leave the peer waiting on a live connection.
    pub fn send(&self, line: String) -> Result<(), &'static str> {
        if let Ok(permit) = self.budget.clone().try_acquire_many_owned(charge(&line)) {
            if self.tx.try_send((line, permit)).is_ok() {
                return Ok(());
            }
        }
        self.budget.close();
        self.abort.notify_one();
        Err("line queue full or closed")
    }
}

impl LineReceiver {
    pub async fn recv(&mut self) -> Option<String> {
        tokio::select! {
            biased;
            _ = self.abort.notified() => {
                self.rx.close();
                None
            }
            entry = self.rx.recv() => entry.map(|(line, _)| line),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[tokio::test]
    async fn backpressure_releases_in_order_on_receive() {
        for (count, capacity) in [(MESSAGES, 8), (2, BYTES / 2)] {
            let (tx, mut rx) = channel();
            for _ in 0..count {
                tx.forward(String::with_capacity(capacity)).await.unwrap();
            }
            let next = tx.forward("last".into());
            tokio::pin!(next);
            assert!(next.as_mut().now_or_never().is_none());
            assert_eq!(rx.recv().await.unwrap(), "");
            next.await.unwrap();
            for _ in 1..count {
                assert_eq!(rx.recv().await.unwrap(), "");
            }
            assert_eq!(rx.recv().await.unwrap(), "last");
        }
    }

    #[tokio::test]
    async fn sync_overload_ends_stream() {
        let (tx, mut rx) = channel();
        tx.send(String::with_capacity(BYTES + 1)).unwrap();
        assert!(tx.send("overflow".into()).is_err());
        assert!(rx.recv().await.is_none());
        assert!(tx.forward("closed".into()).await.is_err());
    }

    #[tokio::test]
    async fn disconnect_wakes_blocked_sender() {
        let (tx, rx) = channel();
        tx.forward(String::with_capacity(BYTES)).await.unwrap();
        let next = tx.forward("waiting".into());
        tokio::pin!(next);
        assert!(next.as_mut().now_or_never().is_none());
        drop(rx);
        assert!(next.await.is_err());
    }
}
