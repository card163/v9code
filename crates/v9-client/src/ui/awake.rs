//! Keeps the Mac from going to sleep on its own while an agent is working or a dropped connection is being
//! brought back: a sleeping Mac drops every socket, and the turn in progress is cut off.
//! The screen may still lock and the display may still turn off; only idle sleep of the system is held back.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

#[cfg(windows)]
mod win {
    #[link(name = "kernel32")]
    extern "system" {
        pub fn SetThreadExecutionState(flags: u32) -> u32;
    }
    pub const ES_CONTINUOUS: u32 = 0x8000_0000;
    pub const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
}

/// How often the window looks at the clock, and how much later than that a look must come to mean a sleep.
const LOOK: Duration = Duration::from_secs(10);
const SLEPT: Duration = Duration::from_secs(30);

pub(super) struct Awake {
    child: Option<Child>,
    #[cfg(windows)]
    held: bool,
    looked: SystemTime,
}

impl Default for Awake {
    fn default() -> Self {
        Self { child: None, #[cfg(windows)] held: false, looked: SystemTime::now() }
    }
}

impl Awake {
    /// Holds (`want`) or releases the hold. Cheap to call every frame.
    pub(super) fn set(&mut self, want: bool) {
        #[cfg(windows)]
        {
            // per thread, and the window's thread is the one that calls this
            if want != self.held {
                let flags = if want { win::ES_CONTINUOUS | win::ES_SYSTEM_REQUIRED } else { win::ES_CONTINUOUS };
                // SAFETY: a plain call with flag bits
                unsafe { win::SetThreadExecutionState(flags) };
                self.held = want;
            }
        }
        if !cfg!(target_os = "macos") {
            return;
        }
        if let Some(child) = &mut self.child {
            // a caffeinate that ended by itself is started again
            if !matches!(child.try_wait(), Ok(None)) {
                self.child = None;
            }
        }
        match (want, self.child.is_some()) {
            (true, false) => {
                // -i: no idle sleep; -w: ends by itself when this app does, however it ends
                self.child = Command::new("/usr/bin/caffeinate")
                    .args(["-i", "-w", &std::process::id().to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok();
            }
            (false, true) => {
                if let Some(mut child) = self.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            _ => {}
        }
    }
}

impl Awake {
    /// True once when the computer has slept since the last look. The window must look every `LOOK`
    /// (`ctx.request_repaint_after`), so a much longer gap can only be a sleep.
    pub(super) fn woke(&mut self) -> bool {
        let now = SystemTime::now();
        let gap = now.duration_since(self.looked).unwrap_or_default();
        self.looked = now;
        gap >= SLEPT
    }

    pub(super) fn look_again_in() -> Duration {
        LOOK
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.set(false);
    }
}
