//! The panel surface and the shell layout through the crate's public API: every case of `shell-layout.test.mjs`, and the
//! ownership and handover cases of `panel-epoch.test.mjs` and `panel-handoff.test.mjs` that do not need a picker factory
//! (the picker-specific ones are the pickers' own tests). The unit tests of each module sit beside it.

use mixdog_tui::surface::epoch::PanelValue;
use mixdog_tui::surface::latch::IndexModePanel;
use mixdog_tui::surface::layout::{PromptBoxRect, ShellLayoutInput, ShellRefs, TextEntryPrompt, compute_shell_layout};
use mixdog_tui::surface::owner::PanelSurface;
use mixdog_tui_widgets::picker::IndexMode;

fn base_input() -> ShellLayoutInput {
    ShellLayoutInput {
        panel_transition_epoch: 1,
        tui_ready: true,
        rows: 40,
        frame_columns: 100,
        prompt_hint_tone: "info".into(),
        text_entry_layout_rows: 1,
        prompt_content_columns: 96,
        ..ShellLayoutInput::default()
    }
}

fn base_refs() -> ShellRefs {
    ShellRefs { prompt_box_rect: Some(PromptBoxRect { x: 1, ..PromptBoxRect::default() }), ..ShellRefs::default() }
}

#[test]
fn a_sign_in_url_in_a_text_entry_prompt_only_takes_the_rows_the_terminal_leaves() {
    let url = format!("https://claude.ai/oauth/authorize?{}", "q".repeat(433));
    for rows in [24, 14, 12] {
        let input = ShellLayoutInput {
            rows,
            frame_columns: 40,
            provider_prompt: Some(TextEntryPrompt { kind: "oauth-code".into(), detail: url.clone() }),
            ..base_input()
        };
        let layout = compute_shell_layout(&input, &mut base_refs());
        assert!(layout.has_text_entry_prompt, "rows {rows}");
        assert!(layout.text_entry_detail_rows <= layout.text_entry_url_max_rows, "rows {rows}");
        assert!(layout.floating_panel_rows <= layout.max_floating_panel_rows, "rows {rows}");
        assert_eq!(layout.text_entry_rows, 6 + layout.text_entry_content_rows + layout.text_entry_detail_rows, "rows {rows}");
    }
}

// The ownership cases of panel-epoch.test.mjs and panel-handoff.test.mjs through the public API.

#[derive(Clone, Debug, PartialEq)]
struct Panel {
    kind: &'static str,
    title: &'static str,
    mode: Option<IndexMode>,
}

impl PanelValue for Panel {
    fn kind(&self) -> &str {
        self.kind
    }
    fn title(&self) -> &str {
        self.title
    }
}

impl IndexModePanel for Panel {
    fn index_mode(&self) -> Option<IndexMode> {
        self.mode
    }
    fn with_index_mode(self, mode: IndexMode) -> Self {
        Self { mode: Some(mode), ..self }
    }
}

const fn titled(title: &'static str) -> Panel {
    Panel { kind: "", title, mode: None }
}

type Surface = PanelSurface<Panel, &'static str, ()>;

#[test]
fn every_late_paint_shape_is_rejected_once_the_surface_changed_hands() {
    let mut surface = Surface::new();
    surface.set_picker(Some(titled("Settings")));
    surface.take_events();
    let mut own = surface.claim();
    let mut copy = own.clone();
    let deferred = own.defer();

    // Undisturbed, every use paints (the probe below is not vacuous): a plain paint, a copy of the claim, a deferred callback.
    assert!(own.paint(&mut surface, Some(titled("Settings"))));
    assert!(copy.paint(&mut surface, Some(titled("Settings"))));
    assert_eq!(own.run_deferred(&surface, deferred, || ()), Some(()));
    assert_eq!(surface.take_events().len(), 2);

    // Esc: the user takes the surface back, and the async work settles after it.
    surface.set_picker(None);
    surface.take_events();
    assert!(!own.paint(&mut surface, Some(titled("Settings"))));
    assert!(!copy.paint(&mut surface, Some(titled("Settings"))));
    assert_eq!(own.run_deferred(&surface, deferred, || ()), None);
    assert!(surface.take_events().is_empty());
    assert_eq!(surface.picker(), None);
}
