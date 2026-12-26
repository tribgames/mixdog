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
  // Settings: providers, models and the harness
  'settings/auth-panel.tsx': { input: 6 },
  'settings/auto-effort-judge.tsx': { input: 3 },
  'settings/custom-model-editor.tsx': { input: 3 },
  'settings/custom-provider-key-fields.tsx': { input: 3 },
  'settings/custom-provider-models-list.tsx': { input: 1 },
  'settings/custom-provider-section.tsx': { input: 2 },
  'settings/custom-request-options.tsx': { textarea: 1 },
  'settings/harness-model-panel.tsx': { input: 2, textarea: 1 },
  'settings/harness-shared.tsx': { radio: 1, textarea: 2 },
  'settings/harness-system-panel.tsx': { input: 2, textarea: 1 },
  'settings/harness-system-preview.tsx': { textarea: 1 },
  'settings/model-management-panel.tsx': { checkbox: 1, input: 1 },
  'settings/network-proxy-settings.tsx': { input: 1, select: 1 },
  'settings/provider-panel.tsx': { input: 4 },
  'ProviderAccountsList.tsx': { input: 1 },

  // Settings: the look, this device and its connections
  'settings/appearance-panel.tsx': { range: 2 },
  'settings/capability-controls.tsx': { checkbox: 1, input: 2 },
  'settings/connection-dialogs.tsx': { input: 2 },
  'settings/feedback-dialog.tsx': { input: 1, radio: 1, textarea: 1 },
  'settings/import-conversations-parts.tsx': { checkbox: 2, input: 1 },
  'settings/notification-panel.tsx': { range: 1 },
  'settings/OnboardingWizard.tsx': { input: 2 },
  'settings/pair-list-rows.tsx': { input: 2 },
  'settings/skin-custom-dialog.tsx': { range: 1 },
  'settings/skin-panel.tsx': { range: 1 },
  'settings/ssh-address-dialog.tsx': { input: 3 },
  'settings/ssh-askpass-prompt.tsx': { input: 1 },
  'settings/ssh-host-dialogs.tsx': { checkbox: 1, input: 3, radio: 2 },
  'settings/ssh-host-key-views.tsx': { input: 1 },
  'settings/ssh-server-logins-dialog.tsx': { input: 2 },
  'settings/voice-vocabulary.tsx': { textarea: 1 },

  // Extensions and connectors
  'settings/connector-dialogs.tsx': { input: 4, textarea: 1 },
  'settings/dreamina-connector.tsx': { input: 1 },
  'settings/extension-panels.tsx': { input: 1 },
  'settings/instruction-editor.tsx': { textarea: 1 },
  'settings/mcp-editor-dialog.tsx': { input: 8 },
  'settings/skill-editor.tsx': { checkbox: 1, input: 3, select: 1, textarea: 2 },
  'settings/tool-name-input.tsx': { input: 1 },

  // Bots, routines and workflows
  'agent-create-dialog.tsx': { input: 2 },
  'agent-instruction-editors.tsx': { textarea: 1 },
  'AgentActivityPane.tsx': { input: 1 },
  'AgentProfilePane.tsx': { input: 2 },
  'AgentRoomsSection.tsx': { input: 1 },
  'model-catalog.tsx': { input: 1 },
  'route-editor-auto-effort.tsx': { checkbox: 1 },
  'route-editor-panes.tsx': { input: 1, range: 1 },
  'SchedulesView.tsx': { input: 1 },
  'WebhooksView.tsx': { input: 2, textarea: 1 },
  'workflow-dialogs.tsx': { checkbox: 1, input: 4, textarea: 1 },

  // Projects, code and GitHub
  'branch-menu.tsx': { input: 2 },
  'composer-panels/project.tsx': { input: 1 },
  'editor-pane-surfaces.tsx': { input: 1 },
  'github/GithubActionForm.tsx': { checkbox: 1, input: 1, select: 1, textarea: 1 },
  'github/GithubDock.tsx': { select: 1 },
  'github/GithubPanel.tsx': { input: 2, select: 1 },
  'github/GithubReviewForm.tsx': { select: 1, textarea: 1 },
  'HostFolderBrowser.tsx': { input: 1 },
  'ProjectAddDialogHost.tsx': { input: 1 },
  'ProjectEditorDialog.tsx': { input: 1 },
  'ProjectMemoryRows.tsx': { select: 1, textarea: 2 },
  'PullRequestCreateForm.tsx': { checkbox: 1, input: 1, textarea: 1 },
  'PullRequestEditor.tsx': { select: 1 },
  'PullRequestsPane.tsx': { input: 1 },
  'rich-markdown/RichMarkdownNodeViews.tsx': { select: 1 },
  'rich-markdown/RichMarkdownOverlays.tsx': { input: 3, textarea: 1 },
  'rich-markdown/RichMarkdownToolbar.tsx': { select: 1 },
  'SearchPane.tsx': { input: 1 },
  'ServerPortsPanel.tsx': { input: 2 },
  'source-control-branch-picker.tsx': { input: 1 },
  'source-control-changes-header.tsx': { checkbox: 1 },
  'source-control-file-row.tsx': { checkbox: 1 },
  'SourceControlCommitForm.tsx': { input: 1, textarea: 1 },
  'SourceControlViewControls.tsx': { input: 2 },
  'WorkbenchProblems.tsx': { input: 1 },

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
