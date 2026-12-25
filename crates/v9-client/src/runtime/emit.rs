//! How the backend reaches the window: events and requests are queued, and the window is asked to repaint at a pace that suits what changed.

use super::*;

/// When the window was last asked to repaint, and whether a later ask is already waiting.
#[derive(Default)]
pub(super) struct Gate {
    last: Mutex<Option<Instant>>,
    waiting: AtomicBool,
}

/// How often streamed words (agent text, tool output) repaint the window at most.
const STREAM_GAP: Duration = Duration::from_millis(33);
/// The same for terminal output, which should feel immediate.
const TERM_GAP: Duration = Duration::from_millis(10);

#[derive(Clone)]
pub(crate) struct Emit {
    pub(super) tx: mpsc::Sender<Out>,
    pub(super) repaint: Arc<dyn Fn() + Send + Sync>,
    pub(super) focus: tokio::sync::watch::Sender<Option<String>>,
    pub(super) gate: Arc<Gate>,
    pub(super) handle: tokio::runtime::Handle,
}

impl Emit {
    /// An `Emit` for tests in other modules.
    #[cfg(test)]
    pub(crate) fn for_test(tx: std::sync::mpsc::Sender<Out>, handle: tokio::runtime::Handle) -> Emit {
        Emit { tx, repaint: Arc::new(|| {}), focus: tokio::sync::watch::channel(None).0, gate: Arc::default(), handle }
    }

    pub(super) fn out(&self, o: Out) {
        // How soon the window has to show this: at once for anything that changes what the user
        // can do (a request, a result, a status), within a frame or two for streamed words, and
        // not at all for words of a thread that is not on screen.
        let gap = match &o {
            Out::Event(e @ Event::Update { .. }) => (self.on_screen(e.thread())).then_some(STREAM_GAP),
            Out::Event(e @ Event::TermOutput { .. }) => (self.on_screen(e.thread())).then_some(TERM_GAP),
            _ => Some(Duration::ZERO),
        };
        let _ = self.tx.send(o);
        if let Some(gap) = gap {
            self.repaint_within(gap);
        }
    }

    fn on_screen(&self, thread: &str) -> bool {
        self.focus.borrow().as_deref() == Some(thread)
    }

    /// Repaints now if the last repaint was `gap` ago or more, otherwise once `gap` has passed
    /// since it; asks that arrive meanwhile ride along on that one repaint.
    fn repaint_within(&self, gap: Duration) {
        let wait = {
            let mut last = self.gate.last.lock().unwrap();
            let wait = last.map_or(Duration::ZERO, |t| gap.saturating_sub(t.elapsed()));
            if wait.is_zero() {
                *last = Some(Instant::now());
            }
            wait
        };
        if wait.is_zero() {
            (self.repaint)();
        } else if !self.gate.waiting.swap(true, Ordering::SeqCst) {
            let (gate, repaint) = (self.gate.clone(), self.repaint.clone());
            self.handle.spawn(async move {
                tokio::time::sleep(wait).await;
                *gate.last.lock().unwrap() = Some(Instant::now());
                gate.waiting.store(false, Ordering::SeqCst);
                repaint();
            });
        }
    }

    pub(crate) fn event(&self, e: Event) {
        self.out(Out::Event(e));
    }
}
