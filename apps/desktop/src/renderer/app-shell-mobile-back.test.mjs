import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';
import { useAppMobileBack } from './app-shell-mobile-back.ts';
import { useMobileBack } from './mobile-back.ts';

function afterPopState(dom, trigger) {
  return new Promise((resolve, reject) => {
    const targetHistory = dom.window.history;
    const originalForward = targetHistory.forward;
    let pending = 1;
    let insideTrigger = true;
    targetHistory.forward = function (...args) {
      if (!insideTrigger) pending += 1;
      return originalForward.apply(this, args);
    };
    const cleanup = () => {
      clearTimeout(timer);
      dom.window.removeEventListener('popstate', onPop);
      targetHistory.forward = originalForward;
    };
    const timer = setTimeout(() => {
      cleanup();
      reject(new Error('popstate never arrived'));
    }, 2_000);
    function onPop() {
      pending -= 1;
      if (pending <= 0) {
        cleanup();
        setTimeout(resolve, 0);
      }
    }
    dom.window.addEventListener('popstate', onPop);
    try {
      trigger();
    } finally {
      insideTrigger = false;
    }
  });
}

test('mobile Back closes child overlays and sidebar sub-panels before returning from a non-conversation tab', async () => {
  const dom = new JSDOM('<!doctype html><div id="root"></div>', {
    url: 'https://mixdog.test/',
  });
  dom.window.document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');

  const prior = new Map(
    ['window', 'document', 'history', 'IS_REACT_ACT_ENVIRONMENT'].map((key) => [
      key,
      Object.getOwnPropertyDescriptor(globalThis, key),
    ])
  );
  for (const [key, value] of Object.entries({
    window: dom.window,
    document: dom.window.document,
    history: dom.window.history,
    IS_REACT_ACT_ENVIRONMENT: true,
  }))
    Object.defineProperty(globalThis, key, { configurable: true, value });

  const events = [];
  let state = {
    nonConversationTabOpen: false,
    sidebarOpen: false,
    sidebarSubPanelOpen: false,
    childOverlayOpen: false,
  };

  function ChildOverlay({ open, onClose }) {
    useMobileBack(open, onClose);
    return null;
  }

  function TestHarness({ current }) {
    useAppMobileBack({
      nonConversationTabOpen: current.nonConversationTabOpen,
      returnFromNonConversationTab: () => {
        events.push('return-tab');
        state = { ...state, nonConversationTabOpen: false };
      },
      sidebarOpen: current.sidebarOpen,
      applySidebarOpen: (open) => {
        events.push(`sidebar:${open}`);
        state = { ...state, sidebarOpen: open };
      },
      sidebarSubPanelOpen: current.sidebarSubPanelOpen,
      closeSidebarSubPanel: () => {
        events.push('close-subpanel');
        state = { ...state, sidebarSubPanelOpen: false };
      },
      bottomPanelOpen: false,
      setBottomPanelOpen: () => {},
      focusedPaneDockOpen: false,
      closeFocusedPaneDock: () => {},
      settingsOpen: false,
      setSettingsOpen: () => {},
      commandSurface: null,
      closeCommandSurface: () => {},
      onboardingOpen: false,
      setOnboardingOpen: () => {},
      quickAccessMode: null,
      closeQuickAccess: () => {},
      pendingUnsavedClose: false,
      cancelPendingTabClose: () => {},
      updateDialogOpen: false,
      updaterState: { status: 'idle' },
      closeDesktopUpdate: () => {},
    });
    return React.createElement(ChildOverlay, {
      open: current.childOverlayOpen,
      onClose: () => {
        events.push('close-child');
        state = { ...state, childOverlayOpen: false };
      },
    });
  }

  const root = createRoot(dom.window.document.getElementById('root'));
  const rerender = async () => {
    await act(async () => {
      root.render(React.createElement(TestHarness, { current: state }));
    });
  };
  try {
    // Home conversation with nothing open leaves no sentinel.
    await rerender();
    assert.equal(dom.window.history.state?.mixdogBack, undefined);

    // 1. Open non-conversation tab (e.g. File/Diff/Studio) from home conversation.
    state = { nonConversationTabOpen: true, sidebarOpen: false, sidebarSubPanelOpen: false, childOverlayOpen: false };
    await rerender();
    assert.equal(dom.window.history.state?.mixdogBack, 1);

    // 2. Open Sidebar -> open Schedules/Webhooks sub-panel -> open child dialog inside it.
    state = { ...state, sidebarOpen: true };
    await rerender();
    state = { ...state, sidebarSubPanelOpen: true };
    await rerender();
    state = { ...state, childOverlayOpen: true };
    await rerender();
    assert.equal(dom.window.history.state?.mixdogBack, 4);

    // Press Back 4 times: dialog -> sub-panel -> sidebar -> return to conversation.
    await afterPopState(dom, () => dom.window.history.back());
    await rerender();
    await afterPopState(dom, () => dom.window.history.back());
    await rerender();
    await afterPopState(dom, () => dom.window.history.back());
    await rerender();
    await afterPopState(dom, () => dom.window.history.back());
    await rerender();

    assert.deepEqual(events, ['close-child', 'close-subpanel', 'sidebar:false', 'return-tab']);
    assert.equal(dom.window.history.state?.mixdogBack, undefined, 'home conversation leaves no sentinel');
  } finally {
    await act(async () => {
      root.unmount();
    });
    dom.window.close();
    for (const [key, descriptor] of prior) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  }
});
