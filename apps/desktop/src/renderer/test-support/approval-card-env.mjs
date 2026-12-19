import { mock } from 'node:test';
import { JSDOM } from 'jsdom';

// react-dom decides at import time whether a DOM exists, so the globals come first.
export const dom = new JSDOM('<!doctype html><section class="conversation"><div id="root"></div></section>', {
  url: 'https://mixdog.test/',
});
dom.window.Element.prototype.scrollIntoView = () => {};
// jsdom's hasFocus() is true only while an element holds focus; a window with
// the keyboard focus but nothing focused is the real browser's usual state.
let windowHasFocus = true;
dom.window.document.hasFocus = () => windowHasFocus;
export const setWindowFocus = (on) =>
  act(async () => {
    windowHasFocus = on;
    dom.window.dispatchEvent(new dom.window.Event(on ? 'focus' : 'blur'));
  });
for (const key of [
  'window',
  'document',
  'HTMLElement',
  'HTMLInputElement',
  'HTMLTextAreaElement',
  'HTMLButtonElement',
  'Element',
  'Node',
  'navigator',
]) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    value: key === 'window' ? dom.window : dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const {
  ApprovalCard,
  HeldRequestCard,
  publishHeldSettlements,
  releaseApprovalCardState,
  releaseApprovalSessionState,
  retainHeldSettlements,
} = await import('../ApprovalCard.tsx');
const { QuestionCard } = await import('../QuestionCard.tsx');
const { TranscriptRow } = await import('../transcript-row.tsx');
const { easedAt, installHeightMotion, MOTION_MS } = await import('./height-motion.mjs');

mock.timers.enable({ apis: ['Date'] });
export const settle = () =>
  act(async () => {
    mock.timers.tick(450);
    dom.window.dispatchEvent(new dom.window.Event('focus'));
  });

export async function mount(element) {
  const doc = dom.window.document;
  const root = createRoot(doc.getElementById('root'));
  await act(async () => root.render(element));
  const buttons = () => [...doc.querySelectorAll('.approval-prompt .approval-buttons .approval-button')];
  return {
    doc,
    /** Renders `next` in the same root, as a parent rendering again would. */
    show: (next) => act(async () => root.render(next)),
    /** The decision buttons' labels, left to right. */
    rows: () => buttons().map((button) => button.querySelector('.approval-button-label').textContent),
    row: (index) => buttons()[index],
    button: (label) => buttons().find((button) => button.querySelector('.approval-button-label').textContent === label),
    title: () => doc.querySelector('.approval-title')?.textContent,
    requester: () => doc.querySelector('.approval-chip-name')?.textContent,
    // A pointer click (detail 1); keyboard activation clicks with detail 0.
    click: (node, detail = 1) =>
      act(async () => node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, detail }))),
    key: (key, options = {}, target = doc.activeElement || doc.body) =>
      act(async () =>
        target.dispatchEvent(
          new dom.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options })
        )
      ),
    type: (field, value) =>
      act(async () => {
        const proto = field.tagName === 'TEXTAREA' ? dom.window.HTMLTextAreaElement : dom.window.HTMLInputElement;
        Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(field, value);
        field.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
      }),
    done: () => act(async () => root.unmount()),
  };
}

export const comment = {
  id: 'a1',
  name: 'github',
  kind: 'outbound',
  agentId: 'github-watcher',
  remember: ['once', 'agent'],
  outbound: {
    category: 'comment',
    target: '22nsuk/mixdog#120',
    account: 'github.com',
    payload: 'LGTM',
    editable: ['body'],
    details: {},
  },
};

export function card(approval, extra = {}) {
  const decisions = [];
  const element = React.createElement(ApprovalCard, {
    approval,
    resolve: async (decision) => {
      decisions.push(decision);
      return true;
    },
    ...extra,
  });
  return { element, decisions };
}

export const loginTakeover = (id, extra = {}) => ({
  id,
  name: 'ask_user',
  kind: 'takeover',
  sessionId: 'sess-login',
  takeover: {
    surface: 'browser',
    instructions: 'Sign in',
    purpose: 'login',
    url: 'https://accounts.example.com/login',
    origin: 'https://accounts.example.com',
  },
  ...extra,
});

/** A desktop whose sign-in window ends however the test says. */
export function loginDesktop() {
  const calls = [];
  const ends = [];
  return {
    calls,
    end: (status) => act(async () => ends.shift()(status)),
    api: {
      takeoverReady: async () => true,
      browserLoginStatus: async () => ({ state: 'idle' }),
      browserLoginOpen: (sessionId, id) => {
        calls.push([sessionId, id]);
        return new Promise((resolve) => ends.push(resolve));
      },
      browserProfileImportSources: async () => [],
    },
  };
}

export const secretRequest = (id, secret = {}, extra = {}) => ({
  id,
  name: 'ask_user',
  kind: 'secret',
  sessionId: 'sess-secret',
  remember: ['once'],
  secret: { requestId: `secret_${id}0123456789`, surface: 'browser', target: 'bank', field: 'Password', ...secret },
  ...extra,
});

export {
  act,
  createRoot,
  easedAt,
  HeldRequestCard,
  installHeightMotion,
  MOTION_MS,
  publishHeldSettlements,
  QuestionCard,
  React,
  releaseApprovalCardState,
  releaseApprovalSessionState,
  retainHeldSettlements,
  TranscriptRow,
};
