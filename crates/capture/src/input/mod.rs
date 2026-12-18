//! Cursor, click, key and text-caret logging while recording. Output is the `InputLog` of
//! `screencraft-core`, with times in milliseconds from the first video frame.

#[cfg(target_os = "macos")]
mod ax;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

use screencraft_core::input::{Button, InputLog};
use screencraft_core::project::Rect;
use std::sync::mpsc::SyncSender;
use std::time::Instant;

/// Real-time input events emitted while recording for the optional live Markdown guide writer.
#[derive(Clone, Debug)]
pub enum LiveInputEvent {
    Click { at: Instant, x: f64, y: f64, button: Button },
    TypedChar { at: Instant, ch: char },
    Backspace { at: Instant },
    Shortcut { at: Instant, mods: u8, label: String },
}

#[cfg(target_os = "macos")]
pub fn accessibility_trusted() -> bool {
    ax::trusted()
}

#[cfg(not(target_os = "macos"))]
pub fn accessibility_trusted() -> bool {
    true
}

pub struct InputTracker(platform::InputTracker);

impl InputTracker {
    /// Start logging. `display_id` selects the coordinate space on platforms that need one.
    pub fn start(display_id: Option<u32>) -> Self {
        Self::start_with_live(display_id, None)
    }

    /// Start logging and optionally forward live events (clicks, shortcuts, typed text) without blocking.
    pub fn start_with_live(display_id: Option<u32>, live_tx: Option<SyncSender<LiveInputEvent>>) -> Self {
        #[cfg(target_os = "macos")]
        {
            let _ = (display_id, live_tx);
            Self(platform::InputTracker::start())
        }
        #[cfg(windows)]
        {
            let d = crate::monitors::display(display_id).expect("no display");
            Self(platform::InputTracker::start_with_live(d, live_tx))
        }
        #[cfg(target_os = "linux")]
        {
            let _ = live_tx;
            Self(platform::InputTracker::start(display_id))
        }
    }

    /// Stop and convert to times relative to `zero`.
    pub fn finish(self, zero: Instant, bounds: Rect) -> InputLog {
        self.0.finish(zero, bounds)
    }
}
