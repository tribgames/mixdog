import assert from 'node:assert/strict';
import test from 'node:test';

import { bottomPanelOpenForPane, restoreBottomPanelOpenPaneIds } from './bottom-panel-pane-state.ts';

test('legacy global panel state migrates to the active PANE', () => {
  const openPaneIds = restoreBottomPanelOpenPaneIds({ open: true }, 'pane-a');
  assert.equal(bottomPanelOpenForPane(openPaneIds, 'pane-a'), true);
  assert.equal(bottomPanelOpenForPane(openPaneIds, 'pane-b'), false);
});
