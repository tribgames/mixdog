// The app draws its own form controls (this folder). A browser's own checkbox, radio, select or slider, and an input or a
// textarea with a style of its own, stand only where a field is no form's: SPECIAL. What is left from before is REMAINING.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import { rawControls } from './raw-controls.mjs';

const renderer = new URL('../', import.meta.url);

/** Places that keep a field of their own. */
const SPECIAL = {
  // Where a message is written.
  'BtwCard.tsx': { input: 1 },
  'Composer.tsx': { textarea: 1 },
  'QuestionCard.tsx': { input: 1 },
  'ReplySelectionMenu.tsx': { input: 1 },
  'skin-companion-pet.tsx': { input: 1 },
  'studio-composer.tsx': { textarea: 1 },
  // An approval card's own fields, one-time codes.
  'ApprovalCard.tsx': { input: 3, textarea: 1 },
  'ShellPromptCard.tsx': { input: 1 },
  'settings/remote-hosts-panel.tsx': { input: 1 },
  // A table's cells in the code editor.
  'editor-delimited-grid.tsx': { textarea: 2 },
  // A browser's address bar and what types into a page or a PC from afar.
  'BrowserPane.lazy.tsx': { input: 1 },
  'IsolatedBrowserView.tsx': { textarea: 1 },
  'RemoteBrowserChrome.tsx': { input: 2, textarea: 1 },
  'RemoteScreenPane.tsx': { textarea: 1 },
  // Find bars and the search over the window.
  'ConversationFindBar.tsx': { input: 1 },
  'SessionSearchDialog.tsx': { input: 1 },
  'TerminalFindBar.tsx': { input: 1 },
  'WorkbenchOverlays.tsx': { input: 1 },
  // A name changed where it stands.
  'app-shell-components.tsx': { input: 1 },
  'explorer-edit-row.tsx': { input: 1 },
  'session-sidebar-rows.tsx': { input: 1 },
  'session-sidebar-sections.tsx': { input: 1 },
  'SessionTerminalTabs.tsx': { input: 1 },
  'studio-board-components.tsx': { input: 1 },
  'workspace-single-tab-title.tsx': { input: 1 },
  'workspace-tab-cell.tsx': { input: 1 },
  // A film's play bar.
  'visualize-comment-media.tsx': { range: 1 },
};

/** Places not moved yet, area by area. A number only goes down, and a place at none leaves the list. */
const REMAINING = {
  // Conversation, browser and media
  'ApprovalCard.tsx': { checkbox: 1, radio: 1 },
  'BrowserImportDialog.tsx': { checkbox: 2, select: 1 },
  'BrowserPagePrompts.tsx': { input: 1, radio: 1, select: 1 },
  'command-surface-inherit.tsx': { radio: 2 },
  'ComposerGoalDialog.tsx': { input: 1, textarea: 1 },
  'ComposerPastedTextDialog.tsx': { textarea: 1 },
  'MessageUndoDialog.tsx': { checkbox: 2 },
  'RemoteScreenPane.tsx': { input: 2 },
  'studio-area-editor.tsx': { range: 1, textarea: 1 },
  'studio-detail-edits.tsx': { range: 1 },
  'studio-gallery.tsx': { range: 1 },
  'studio-route-menu-panes.tsx': { input: 1, range: 1 },
  'StudioPanel.tsx': { input: 1 },
  'visualize-comment-card.tsx': { textarea: 1 },
  'VisualizeTweaks.tsx': { checkbox: 1, input: 1, range: 1, select: 1 },
};

const USE = {
  input: 'TextField, SearchField, NumberField, PasswordField or PathField (ui/fields.tsx)',
  textarea: 'TextArea (ui/fields.tsx)',
  select: 'Select (ui/select.tsx)',
  checkbox: 'Switch (ui/switch.tsx) for what acts at once, Checkbox for what waits for a Save',
  radio: 'RadioGroup (ui/choice.tsx) or Segmented (ui/segments.tsx)',
  range: 'Slider (ui/slider.tsx)',
};

function drawnNow() {
  const drawn = {};
  for (const entry of readdirSync(renderer, { recursive: true })) {
    const file = entry.replaceAll('\\', '/');
    if (!/\.tsx?$/.test(file) || /^(?:ui|test-support)\/|\.test\./.test(file)) continue;
    const found = rawControls(file, readFileSync(new URL(file, renderer), 'utf8'));
    if (Object.keys(found).length) drawn[file] = found;
  }
  return drawn;
}

test('no screen draws a form control of its own beside the shared ones', () => {
  const drawn = drawnNow();
  const added = [];
  const moved = [];
  for (const file of new Set([...Object.keys(drawn), ...Object.keys(SPECIAL), ...Object.keys(REMAINING)])) {
    for (const [kind, use] of Object.entries(USE)) {
      const now = drawn[file]?.[kind] ?? 0;
      const left = REMAINING[file]?.[kind] ?? 0;
      const known = (SPECIAL[file]?.[kind] ?? 0) + left;
      if (now > known) added.push(`${file}: ${now - known} new ${kind}. Use ${use}.`);
      if (now < known) moved.push(`${file}: ${kind} ${left} -> ${Math.max(0, left - (known - now))}`);
    }
  }
  assert.deepEqual(added, [], 'a control of the browser or of its own style came in; no number here goes up for it');
  assert.deepEqual(moved, [], 'controls moved to the shared ones: write the smaller numbers in REMAINING');
});

test('each kind of control is found however it is written', () => {
  const source = `
    const a = <input type="checkbox" checked />;
    const b = <input type={'radio'} />;
    const c = <input type={shown ? 'text' : 'password'} />;
    const d = <><input /><input type="file" hidden /><select><option /></select><textarea></textarea></>;
    const e = React.createElement('select', null);
    const f = document.createElement('textarea');
    const g = '<input type="range">';
  `;
  assert.deepEqual(rawControls('x.tsx', source), { checkbox: 1, radio: 1, input: 2, select: 2, textarea: 1 });
});
