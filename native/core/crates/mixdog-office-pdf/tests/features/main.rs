//! Feature tests of the PDF backend: a document written from blocks reads back as the text that went into it.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mixdog_office_base::write_note::WriteNote;

mod analysis;
mod content_ops;
mod forms;
mod ocr;
mod pixels;
mod written;

// The suites that were binaries of their own; one binary is one link of the dependency graph instead of five.
#[path = "../ocr_engine.rs"]
mod ocr_engine;
#[path = "../preview_render.rs"]
mod preview_render;
#[path = "../render_text.rs"]
mod render_text;
#[path = "../security.rs"]
mod security;

struct Noted(Mutex<Vec<PathBuf>>);

impl WriteNote for Noted {
    fn note_write(&self, path: &Path) {
        self.0.lock().expect("lock").push(path.to_path_buf());
    }
}
