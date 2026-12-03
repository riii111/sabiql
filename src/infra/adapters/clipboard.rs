#[cfg(not(target_os = "android"))]
use std::sync::{Mutex, PoisonError};

use crate::app::ports::outbound::clipboard::{ClipboardError, ClipboardWriter};

#[derive(Default)]
pub struct ArboardClipboard {
    // On X11 and Wayland the copied text lives in the process that owns the
    // selection, so dropping the handle right after `set_text` empties the clipboard.
    #[cfg(not(target_os = "android"))]
    clipboard: Mutex<Option<arboard::Clipboard>>,
}

impl ArboardClipboard {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(not(target_os = "android"))]
impl ClipboardWriter for ArboardClipboard {
    fn copy_text(&self, content: &str) -> Result<(), ClipboardError> {
        let mut guard = self
            .clipboard
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Opened on first copy so a headless session still starts; retried if it fails.
        let clipboard = match guard.as_mut() {
            Some(clipboard) => clipboard,
            None => guard.insert(arboard::Clipboard::new().map_err(ClipboardError::backend)?),
        };
        clipboard.set_text(content).map_err(ClipboardError::backend)
    }
}

#[cfg(target_os = "android")]
impl ClipboardWriter for ArboardClipboard {
    fn copy_text(&self, _content: &str) -> Result<(), ClipboardError> {
        Err(ClipboardError::Unavailable("Clipboard unavailable".into()))
    }
}
