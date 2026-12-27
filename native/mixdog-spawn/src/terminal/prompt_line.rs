//! The line PowerShell reads behind its prompt, and when its reader has to be told of a new width.
//!
//! PSReadLine keeps the column its prompt ends in and takes the remainder of it by a new width: right while the prompt stands on one row,
//! wrong once it has been wrapped. Only then is the key typed that has the shell find the prompt's end again (`integration.rs`): any key is
//! an event to PSReadLine, and one typed into a completion menu or a history search ends it.

/// Told by the shell as it starts to read (`W;<width>;<length>;<keys>`), only while the key is bound there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PromptLine {
    /// The width the shell looked at last: the key has it wait until the console has another.
    seen: u16,
    /// The PTY's width.
    cols: u16,
    /// The cells of the prompt's last line, over all rows it is wrapped to.
    length: u32,
    /// The control characters (one bit each) that open a menu or a search, which reads the keys after it itself.
    opening: u32,
    /// Such a menu or search may be open.
    open: bool,
    /// PSReadLine has the prompt's end right at `cols`.
    placed: bool,
}

impl PromptLine {
    pub(super) fn parse(body: &str) -> Option<Self> {
        let mut parts = body.split(';');
        let (width, length, keys) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let width = width.parse().ok()?;
        let opening = u32::from_str_radix(keys, 16).ok()?;
        Some(Self { seen: width, cols: width, length: length.parse().ok()?, opening, open: false, placed: true })
    }

    /// The user typed `data`. What closes a menu or a search for certain is known, not all that does: else it counts as open.
    pub(super) fn typed(&mut self, data: &str) {
        if data == "\x1b" {
            self.open = false;
            return;
        }
        for key in data.bytes().filter(|byte| *byte < 0x20) {
            if matches!(key, b'\r' | 0x03) {
                self.open = false;
            } else if self.opening >> key & 1 == 1 {
                self.open = true;
            }
        }
    }

    /// The PTY is `cols` wide now: how often the key is to be typed.
    pub(super) fn resized(&mut self, cols: u16) -> usize {
        if cols == self.cols {
            return 0;
        }
        let before = std::mem::replace(&mut self.cols, cols);
        if self.placed && self.length < u32::from(before.min(cols)) {
            return 0;
        }
        self.placed = !self.open;
        if self.open {
            return 0;
        }
        // Where the shell was not told of `before`, the first key may still find it instead of `cols`: the second waits for `cols`.
        let keys = if self.seen == before { 1 } else { 2 };
        self.seen = cols;
        keys
    }
}
