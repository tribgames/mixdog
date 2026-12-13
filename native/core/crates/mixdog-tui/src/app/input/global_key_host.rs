//! The application's side of the global key handler ([`GlobalKeyHost`]).

use mixdog_term::selection::SelectionRect as TermRect;
use serde_json::Value;

use super::super::AppState;
use super::text_of;
use crate::handlers::global_keys::{ApprovalDecision, SelectionMove, ToolApproval};
use crate::handlers::host::GlobalKeyHost;
use crate::mouse::host::PromptSelection;
use crate::mouse::{FocusMove, Mouse};
use crate::slash::commands::OverlayOwner;
use crate::transcript::window::selection_shift::SelectionRect;

fn region_name(region: crate::mouse::Region) -> &'static str {
    match region {
        crate::mouse::Region::Transcript => "transcript",
        crate::mouse::Region::Status => "status",
        crate::mouse::Region::Prompt => "prompt",
    }
}

fn shifted_rect(rect: &TermRect) -> SelectionRect {
    SelectionRect {
        mode: None,
        x1: i64::from(rect.x1),
        y1: i64::from(rect.y1),
        x2: i64::from(rect.x2),
        y2: i64::from(rect.y2),
        clip_y1: rect.clip_y1.map(i64::from),
        clip_y2: rect.clip_y2.map(i64::from),
        capture_text: Some(rect.capture_text),
    }
}

impl GlobalKeyHost for AppState {
    fn settle_stuck_drag(&mut self) {
        let now = self.clock.now();
        self.with_mouse(|app, mouse| mouse.settle_stuck_drag(app, now));
    }

    fn tool_approval(&self) -> Option<ToolApproval> {
        let approval = self.tool_approval_value()?;
        let kind = text_of(&approval, "kind");
        let lasting_only = (kind.is_empty() || kind == "approval") && approval.get("lastingOnly") == Some(&Value::Bool(true));
        Some(ToolApproval { id: approval.get("id").map(mixdog_js::value_to_string).unwrap_or_default(), kind, lasting_only })
    }

    fn resolve_tool_approval(&mut self, id: &str, decision: ApprovalDecision) {
        self.finish_approval(id, decision.approved, decision.reason, None, None);
    }

    fn picker_open(&self) -> bool {
        self.surface.picker().is_some()
    }

    fn prompt_selection_text(&self) -> Option<String> {
        self.prompt.selection.as_ref().map(|selection| selection.text.clone())
    }

    fn drag_region(&self) -> Option<String> {
        self.mouse.as_ref()?.drag.region.map(|region| region_name(region).to_owned())
    }

    fn drag_rect(&self) -> Option<SelectionRect> {
        self.mouse.as_ref()?.drag.rect.as_ref().map(shifted_rect)
    }

    fn copy_to_clipboard(&mut self, text: &str) -> Result<(), String> {
        mixdog_term::clipboard::copy_to_clipboard(&mut std::io::stdout(), text, false).map(|_| ()).map_err(|error| error.0)
    }

    fn copy_selection(&mut self) {
        self.with_mouse(|app, mouse| mouse.copy_selection(app));
    }

    fn toggle_expand(&mut self) {
        self.tool_output_expanded = !self.tool_output_expanded;
    }

    fn grid_selection_active(&self) -> bool {
        self.mouse.as_ref().is_some_and(Mouse::grid_selection_active)
    }

    fn move_selection_focus(&mut self, direction: SelectionMove) -> bool {
        let now = self.clock.now();
        let step = match direction {
            SelectionMove::Left => FocusMove::Left,
            SelectionMove::Right => FocusMove::Right,
            SelectionMove::Up => FocusMove::Up,
            SelectionMove::Down => FocusMove::Down,
            SelectionMove::LineStart => FocusMove::LineStart,
            SelectionMove::LineEnd => FocusMove::LineEnd,
        };
        self.with_mouse(|app, mouse| mouse.move_selection_focus(app, step, now)).unwrap_or(false)
    }

    fn scroll_focus(&self) -> OverlayOwner {
        self.overlay_owner_now()
    }

    fn rows(&self) -> Option<usize> {
        Some(self.chrome.resize_state().rows)
    }

    fn scroll_transcript_rows(&mut self, delta: i64) {
        self.with_mouse(|app, mouse| app.scroll_rows_with(mouse, delta as f64));
    }

    fn reset_transcript_scroll(&mut self) {
        self.scroll.reset_transcript_scroll();
        self.frame_requested = true;
    }

    fn reset_drag(&mut self) {
        if let Some(mouse) = self.mouse.as_mut() {
            mouse.drag.active = false;
            mouse.drag.region = None;
            mouse.drag.anchor_span = None;
        }
    }

    fn clear_prompt_mouse_selection(&mut self) {
        if let Some(editor) = self.editor.as_mut() {
            PromptSelection::clear(editor);
        }
        self.sync_editor_after_mouse();
    }

    fn clear_selection_rect(&mut self) {
        let now = self.clock.now();
        self.with_mouse(|app, mouse| mouse.apply_selection_rect(app, None, now));
    }

    fn is_windows(&self) -> bool {
        cfg!(windows)
    }
}
