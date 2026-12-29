import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { ComposerDock } from './ComposerDock.tsx';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { t as translate } from './i18n.ts';
import * as quotaContinue from './quota-continue.ts';
import { useConversationIsland } from './use-conversation-island.ts';
import { useConversationQuotaCard, rosterOffersOtherAccount } from './use-conversation-quota-card.ts';
import { inheritSessionDirectly } from './session-inheritance.ts';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';
import { transcriptTurnKeys } from './renderer-logic.mjs';
const { latestQuotaFailure, quotaDismissKey, quotaPanelVisible, quotaRemainingLabel, quotaResetLabel } = quotaContinue;
const quota = { provider: 'anthropic', model: 'claude-opus', resetAt: null };
const failed = (extra = {}) => ({ kind: 'turndone', status: 'failed', quota, ...extra });
const keysFor = (items) => items.map(() => 'turn:u1');
/** Observers the test can fire (width changes). */
const observers = new Set();
function mount(t) {
  const { dom, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'KeyboardEvent', 'MouseEvent', 'MutationObserver', 'CustomEvent'],
    globals: {
      ResizeObserver: class {
        constructor(callback) {
          this.callback = callback;
        }
        observe() {
          observers.add(this);
        }
        unobserve() {}
        disconnect() {
          observers.delete(this);
        }
      },
    },
    rootId: 'root',
  });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  dom.window.requestAnimationFrame = (callback) => dom.window.setTimeout(() => callback(Date.now()), 16);
  dom.window.cancelAnimationFrame = (id) => dom.window.clearTimeout(id);
  dom.window.mixdogDesktop = {};
  t.after(() => defaultSessionLaneStore.clear());
  return { root, document: dom.window.document };
}
const dockProps = (overrides = {}) => ({
  sessionId: 'island-session',
  goalSubmissionId: '',
  showProjectSelector: false,
  reviewItems: [],
  reviewActive: true,
  reviewBusy: false,
  reviewSessionId: '',
  reviewCwd: '',
  children: React.createElement('form', { className: 'composer' }),
  ...overrides,
});
const banner = (document) => document.querySelector('.composer-quota-card');
const dockOrder = (document) =>
  [...document.querySelector('.composer-region').children].flatMap((child) =>
    child.classList.contains('composer-tray')
      ? [...child.querySelector('.composer-tray-body').children].map((item) => item.className)
      : [child.className]
  );
const guidanceText = (otherAccount = false) =>
  otherAccount
    ? translate("Switch accounts or to another provider's model to continue now")
    : translate("Switch to another provider's model to continue now");
function quotaBanner(t) {
  const { root, document } = mount(t);
  const calls = [];
  const render = (quotaCard) =>
    act(async () => root.render(React.createElement(ComposerDock, { ...dockProps(), quotaCard })));
  const resetAt = Date.now() + (2 * 60 + 15) * 60_000 - 1_000;
  return { document, calls, render, resetAt };
}
function QuotaHarness(props) {
  const { quotaCard, quotaResume } = useConversationQuotaCard(props);
  return React.createElement(ComposerDock, { ...dockProps(), quotaCard, quotaResume });
}
const conversation = [
  { kind: 'user', id: 'u1', text: 'hi' },
  { kind: 'assistant', id: 'a1', text: 'hello' },
  { kind: 'turndone', id: 'd1', status: 'done' },
];
const quotaStop = (resetAt) => [
  ...conversation,
  { kind: 'user', id: 'u2', text: 'do it' },
  {
    kind: 'turndone',
    id: 'd2',
    status: 'failed',
    quota: { provider: 'anthropic-oauth', model: 'claude-opus', resetAt },
  },
];
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
/** The host's quota calls and the exhausted provider's account roster. */
function quotaHost(document, roster = null) {
  const host = { schedules: [], cancels: [], retries: [], rosterReads: [], roster };
  document.defaultView.mixdogDesktop = {
    scheduleQuotaResume: async (sessionId) => {
      host.schedules.push(sessionId);
      return true;
    },
    cancelQuotaResume: async (sessionId) => {
      host.cancels.push(sessionId);
      return true;
    },
    invokeCapability: async ({ capability, args, sessionId }) => {
      if (capability === 'retryFailedTurn') {
        host.retries.push({ sessionId, args });
        return { value: true };
      }
      assert.equal(capability, 'getProviderAccounts');
      host.rosterReads.push(args[0]);
      if (!host.roster) throw new Error('no roster');
      return { value: host.roster };
    },
  };
  return host;
}
function quotaProps(overrides = {}) {
  const settledItems = overrides.settledItems ?? quotaStop(Date.now() + 3_600_000);
  return {
    draftMode: false,
    snapshot: { sessionId: 's1' },
    sessionId: 's1',
    pendingPromptCount: 0,
    invokeResult: async (action) => action(),
    ...overrides,
    settledItems,
    settledTurnKeys: transcriptTurnKeys(settledItems),
  };
}
function quotaReservation(t) {
  const now = new Date(2026, 9, 12, 13, 0).getTime();
  t.mock.method(Date, 'now', () => now);
  const { root, document } = mount(t);
  const host = quotaHost(document);
  const resetAt = now + 10 * 60_000;
  const waiting = {
    state: 'waiting',
    turnKey: 'turn:u2',
    provider: 'anthropic-oauth',
    model: 'claude-opus',
    resetAt: now + 24 * 60_000,
  };
  const render = (quotaResume, chatProvider = 'anthropic-oauth', stoppedAt = resetAt) =>
    act(async () => {
      root.render(
        React.createElement(
          QuotaHarness,
          quotaProps({
            chatProvider,
            settledItems: quotaStop(stoppedAt),
            snapshot: { sessionId: 's1', quotaResume },
          })
        )
      );
    });
  return { document, host, waiting, render };
}

export {
  ComposerDock,
  DESKTOP_TOAST_EVENT,
  QuotaHarness,
  banner,
  conversation,
  dockOrder,
  dockProps,
  failed,
  guidanceText,
  inheritSessionDirectly,
  keysFor,
  latestQuotaFailure,
  mount,
  observers,
  quota,
  quotaBanner,
  quotaDismissKey,
  quotaHost,
  quotaPanelVisible,
  quotaProps,
  quotaRemainingLabel,
  quotaReservation,
  quotaResetLabel,
  quotaStop,
  rosterOffersOtherAccount,
  settle,
  transcriptTurnKeys,
  translate,
  useConversationIsland,
};
