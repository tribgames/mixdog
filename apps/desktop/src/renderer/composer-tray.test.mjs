import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const resizeObservers = new Set();
const frames = new Map();
let nextFrameId = 0;

class FakeResizeObserver {
  constructor(callback) {
    this.callback = callback;
    this.targets = new Set();
    this.disconnected = false;
  }
  observe(target) {
    this.targets.add(target);
    resizeObservers.add(this);
  }
  unobserve(target) {
    this.targets.delete(target);
  }
  disconnect() {
    this.disconnected = true;
    this.targets.clear();
    resizeObservers.delete(this);
  }
}

const { window, document, restore } = installTestDom(null, {
  html: '<!doctype html><body></body>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: [
    'navigator',
    'Node',
    'Element',
    'HTMLElement',
    'Event',
    'CustomEvent',
    'MutationObserver',
    'getComputedStyle',
    'localStorage',
    'sessionStorage',
  ],
  globals: {
    ResizeObserver: FakeResizeObserver,
    FileReader: class {
      readAsDataURL(blob) {
        void blob.arrayBuffer().then(
          (buffer) => {
            this.result = `data:${blob.type};base64,${Buffer.from(buffer).toString('base64')}`;
            this.onload?.();
          },
          () => this.onerror?.()
        );
      }
    },
  },
});
after(restore);

Object.defineProperty(window.navigator, 'userAgent', { value: 'Electron' });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => {
  const id = ++nextFrameId;
  frames.set(id, callback);
  return id;
};
window.cancelAnimationFrame = (id) => {
  frames.delete(id);
};
window.HTMLElement.prototype.scrollIntoView = () => {};
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};

const noop = () => {};
window.mixdogDesktop = {
  rendererDiagnostic: noop,
  invokeCapability: async (request) => {
    if (request.capability === 'skillsStatus') return { value: { skills: [] } };
    if (request.capability === 'getVoiceStatus') return { value: { installed: false } };
    return { value: null };
  },
  readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: { skills: [] } })),
  searchProjectFiles: async () => [],
  listProviderModels: async () => [],
  sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
  sections: {
    core: async () => false,
    snapshot: async () => ({ status: 'ready', entries: [] }),
    subscribe: () => noop,
  },
};

const { default: React, act, useLayoutEffect, useRef } = await import('react');
const { createRoot } = await import('react-dom/client');
const { ComposerTray } = await import('./ComposerTray.tsx');
const { ComposerDock } = await import('./ComposerDock.tsx');
const { ConversationComposerDock } = await import('./conversation-pane-composer-dock.tsx');
const { useGoalAfterSubmission } = await import('./session-goal-submission.ts');
const { addReplyQuote, resetReplyQuotes } = await import('./reply-quotes.ts');
const { addVisualizePin, resetVisualizeFeedback } = await import('./visualize-feedback-store.ts');
const { registerTranscriptWidthSync } = await import('./transcript-list-resize-patch.ts');
const { SLOT_HEIGHT } = await import('./composer-island-layout.ts');

function flushFrames() {
  const due = [...frames.values()];
  frames.clear();
  for (const callback of due) callback(0);
}

function fireResize(target, height, width = 400) {
  for (const observer of [...resizeObservers]) {
    if (observer.targets.has(target)) {
      observer.callback([{ target, contentRect: { width, height } }], observer);
    }
  }
}

function rectOf(height, width = 400) {
  return { width, height, top: 0, left: 0, right: width, bottom: height };
}

const HELD = `round(var(${SLOT_HEIGHT}), 1px)`;
const RELEASED = 'calc-size(auto, round(size, 1px))';

// jsdom's style parser drops calc-size(): keep the field's inline height as written.
function keepWrittenHeight(el) {
  const { style } = el;
  let written = style.height;
  const removeProperty = style.removeProperty.bind(style);
  Object.defineProperty(style, 'height', {
    configurable: true,
    get: () => written,
    set: (value) => {
      written = value;
    },
  });
  style.removeProperty = (name) => {
    if (name !== 'height') return removeProperty(name);
    const was = written;
    written = '';
    return was;
  };
}

function samplePin(note = 'tighten gap') {
  return {
    tabId: 't1',
    tabLabel: 'Preview',
    pane: 0,
    paneKind: 'html',
    file: 'index.html',
    note,
    label: 'Button',
    target: {
      type: 'element',
      selector: 'button',
      html: '<button>Save</button>',
      styles: {},
      box: { x: 0, y: 0, width: 40, height: 20 },
      path: ['Button'],
    },
  };
}

function attachDynamicTrayMetrics() {
  const originalAnimate = window.HTMLElement.prototype.animate;
  const animations = [];
  window.HTMLElement.prototype.animate = function animate(keyframes, options) {
    const anim = {
      target: this,
      keyframes,
      options,
      cancelled: false,
      onfinish: null,
      pause() {},
      cancel() {
        this.cancelled = true;
      },
    };
    animations.push(anim);
    return anim;
  };
  return {
    animations,
    restore() {
      if (originalAnimate === undefined) delete window.HTMLElement.prototype.animate;
      else window.HTMLElement.prototype.animate = originalAnimate;
    },
  };
}

const settleMicrotasks = async (rounds = 8) => {
  for (let i = 0; i < rounds; i += 1) await act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
};

test('ComposerTray snaps without remounting on snapKey change, cancels in-flight WAAPI motion, and keeps animating otherwise', async (t) => {
  const host = document.createElement('div');
  document.body.append(host);
  const metrics = attachDynamicTrayMetrics();
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    metrics.restore();
    host.remove();
    frames.clear();
  });

  let naturalHeight = 0;
  let childMounts = 0;
  const parentReads = [];
  const originalGetRect = window.HTMLElement.prototype.getBoundingClientRect;
  window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    if (this.classList?.contains('composer-tray-body')) return rectOf(naturalHeight);
    if (this.classList?.contains('composer-tray')) {
      return rectOf(Number.parseFloat(this.style.getPropertyValue(SLOT_HEIGHT)) || 0);
    }
    return originalGetRect.call(this);
  };
  t.after(() => {
    window.HTMLElement.prototype.getBoundingClientRect = originalGetRect;
  });

  function Probe({ shown }) {
    useRef(0);
    React.useEffect(() => {
      childMounts += 1;
    }, []);
    return shown ? React.createElement('div', { className: 'tray-item' }, 'chip') : null;
  }

  function Harness({ snapKey, shown }) {
    useLayoutEffect(() => {
      const box = host.querySelector('.composer-tray');
      parentReads.push({
        snapKey,
        shown,
        slotHeight: box?.style.getPropertyValue(SLOT_HEIGHT),
        motion: box?.hasAttribute('data-motion'),
      });
    });
    return React.createElement(ComposerTray, { scope: 'sess-1', snapKey }, React.createElement(Probe, { shown }));
  }

  await act(async () => root.render(React.createElement(Harness, { snapKey: 0, shown: false })));
  const box = host.querySelector('.composer-tray');
  const body = host.querySelector('.composer-tray-body');
  body.getBoundingClientRect = () => rectOf(naturalHeight);
  box.getBoundingClientRect = () => rectOf(22);
  assert.equal(childMounts, 1);
  assert.equal(box.style.getPropertyValue(SLOT_HEIGHT), '0px');

  // Interactive growth animates with data-motion.
  naturalHeight = 40;
  await act(async () => root.render(React.createElement(Harness, { snapKey: 0, shown: true })));
  fireResize(body, 40);
  assert.equal(metrics.animations.length, 1);
  assert.deepEqual(metrics.animations[0].keyframes, [{ [SLOT_HEIGHT]: '0px' }, { [SLOT_HEIGHT]: '40px' }]);
  assert.equal(box.hasAttribute('data-motion'), true);
  const previousObserver = [...resizeObservers].find((observer) => observer.targets.has(body));

  // Changing snapKey mid-animation cancels WAAPI motion, updates --island-slot-height before parent layout effect,
  // disconnects the prior observer, and preserves the child instance without remounting.
  naturalHeight = 0;
  await act(async () => root.render(React.createElement(Harness, { snapKey: 1, shown: false })));
  assert.equal(metrics.animations[0].cancelled, true);
  assert.equal(previousObserver.disconnected, true);
  assert.equal(childMounts, 1, 'snapKey must not remount children');
  assert.deepEqual(parentReads.at(-1), {
    snapKey: 1,
    shown: false,
    slotHeight: '0px',
    motion: false,
  });

  // Initial ResizeObserver report at the collapsed natural height starts no animation.
  fireResize(body, 0);
  assert.equal(metrics.animations.length, 1);

  // Subsequent interactive growth and removal with unchanged snapKey animate again.
  naturalHeight = 40;
  await act(async () => root.render(React.createElement(Harness, { snapKey: 1, shown: true })));
  fireResize(body, 40);
  assert.equal(metrics.animations.length, 2);
  metrics.animations[1].onfinish?.();
  naturalHeight = 0;
  await act(async () => root.render(React.createElement(Harness, { snapKey: 1, shown: false })));
  fireResize(body, 0);
  assert.equal(metrics.animations.length, 3);
  assert.deepEqual(metrics.animations[2].keyframes, [{ [SLOT_HEIGHT]: '40px' }, { [SLOT_HEIGHT]: '0px' }]);
});

function dockFixture(t, { onSubmit } = {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const metrics = attachDynamicTrayMetrics();
  const originalGetRect = window.HTMLElement.prototype.getBoundingClientRect;
  window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    if (this.classList?.contains('composer-tray-body')) {
      const hasAttachment = this.querySelector('.composer-attachments:not(.visualize-feedback-cards) > *') !== null;
      const quoteCount = this.querySelectorAll('.composer-quotes > *').length;
      const pinCount = this.querySelectorAll('.visualize-card').length;
      const queueRows = this.querySelectorAll('.composer-queue-row').length;
      const height = (hasAttachment ? 40 : 0) + quoteCount * 32 + pinCount * 36 + queueRows * 40;
      return rectOf(height);
    }
    if (this.classList?.contains('composer-tray')) {
      return rectOf(Number.parseFloat(this.style.getPropertyValue(SLOT_HEIGHT)) || 0);
    }
    return originalGetRect.call(this);
  };
  const root = createRoot(host);
  const syncs = [];
  const unregister = registerTranscriptWidthSync((options) => {
    const inputTray = host.querySelector('form.composer > .composer-tray');
    const queueTray =
      host.querySelector('.composer-region > .composer-tray:has(.composer-queue)') ??
      host.querySelectorAll('.composer-region > .composer-tray')[2] ??
      null;
    const slot = host.querySelector('.composer-island-slot');
    syncs.push({
      options,
      inputSlotHeight: inputTray?.style.getPropertyValue(SLOT_HEIGHT) ?? null,
      inputMotion: inputTray?.hasAttribute('data-motion') ?? false,
      queueSlotHeight: queueTray?.style.getPropertyValue(SLOT_HEIGHT) ?? null,
      slotPresence: slot?.getAttribute('data-presence') ?? null,
      slotHeight: slot?.style.getPropertyValue(SLOT_HEIGHT) ?? null,
    });
  });
  t.after(async () => {
    unregister();
    resetReplyQuotes();
    resetVisualizeFeedback();
    await act(async () => root.unmount());
    window.HTMLElement.prototype.getBoundingClientRect = originalGetRect;
    metrics.restore();
    host.remove();
    frames.clear();
  });

  const submitImpl = onSubmit ?? (async () => true);
  const actions = {
    composerSubmit: (...args) => submitImpl(...args),
    composerAbort: async () => {},
    composerInvokeResult: (action) => action(),
    composerApplySnapshot: noop,
    composerOnNewTask: noop,
    composerOnClearToNewTask: noop,
    composerOnResumeSession: noop,
    composerOnOpenSessions: noop,
    composerOnOpenProjects: noop,
    composerOnOpenSettings: noop,
    composerOnOpenCommandSurface: noop,
    composerOnInherit: async () => false,
    composerQueuedRestored: noop,
  };
  const island = { wrapSubmit: (fn) => fn, approval: null, islandFlash: null, quotaCard: null, quotaResume: null };
  const dropTargetRef = { current: null };

  const render = ({
    sessionId = 'dock-s1',
    busy = false,
    goalSubmissionId = '',
    goalIsland = null,
    heldItems = [],
    steerItems = [],
    settledItems = [],
  } = {}) => {
    const route = {
      sessionId,
      busy,
      provider: 'openai',
      model: 'gpt-test',
      effort: 'medium',
      fast: false,
      fastCapable: false,
    };
    return act(async () =>
      root.render(
        React.createElement(ConversationComposerDock, {
          snapshot: route,
          routeSnapshot: route,
          sessionAddress: sessionId,
          selectedSessionId: sessionId,
          transitioning: false,
          composerFocusRequest: 0,
          projects: [],
          showProjectSelector: false,
          activeProjectPath: 'C:/project',
          activeProjectLabel: 'project',
          onClearProject: noop,
          onSelectProject: noop,
          draftWorkflow: null,
          draftOrchestrationMode: null,
          draftModelSelection: null,
          contextIndicator: null,
          usageReadout: null,
          goalIsland,
          onAddProject: noop,
          draftMode: false,
          draftId: '',
          agentMode: false,
          reviewActive: true,
          dropTargetRef,
          routeProject: 'C:/project',
          island,
          submission: {
            goalSubmissionId,
            reviewItems: [],
            steerItems,
            pendingPromptIds: [],
            holdSlashCommand: noop,
            actions,
          },
          settledItems,
          openFile: noop,
          recoveryScope: sessionId,
          heldItems,
          hasConversation: true,
        })
      )
    );
  };

  return { host, render, metrics, syncs };
}

test('Composer snaps the input tray on submit (attachment, reply quote, visualize feedback) and animates interactive remove', async (t) => {
  let resolveSubmit = null;
  const view = dockFixture(t, {
    onSubmit: () =>
      new Promise((resolve) => {
        resolveSubmit = resolve;
      }),
  });
  await view.render({ sessionId: 'tray-submit' });
  await act(async () => flushFrames());
  const inputTray = view.host.querySelector('form.composer > .composer-tray');
  const inputBody = inputTray.querySelector('.composer-tray-body');
  const animationsOn = (el) => view.metrics.animations.filter((anim) => anim.target === el);

  // 1. Reply quote (zero attachments) + visualize pin: submit snaps quote immediately and syncs dockInset
  // with the updated height even though feedbackPending stays true until submit resolves.
  await act(async () => {
    addReplyQuote('tray-submit', 'quoted line');
    addVisualizePin('tray-submit', samplePin('fix padding'));
  });
  fireResize(inputBody, inputBody.getBoundingClientRect().height);
  const openHeight = inputBody.getBoundingClientRect().height;
  assert.equal(openHeight, 68, 'quote (32) + visualize pin (36) occupy tray height');
  const animsBeforeQuoteSubmit = animationsOn(inputTray).length;
  view.syncs.length = 0;

  await act(async () => {
    view.host
      .querySelector('form.composer')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
  const afterQuoteHeight = inputBody.getBoundingClientRect().height;
  assert.equal(afterQuoteHeight, openHeight - 32, 'quote cleared immediately on submit');
  assert.equal(inputTray.style.getPropertyValue(SLOT_HEIGHT), `${afterQuoteHeight}px`);
  assert.equal(inputTray.hasAttribute('data-motion'), false);
  assert.equal(
    view.syncs.some((entry) => entry.options?.dockInset === true && entry.inputSlotHeight === `${afterQuoteHeight}px`),
    true,
    'dockInset resyncs in the same commit with the quote already collapsed'
  );
  fireResize(inputBody, afterQuoteHeight);
  assert.equal(animationsOn(inputTray).length, animsBeforeQuoteSubmit, 'no collapse animation on quote submit');

  // Resolving submit consumes visualize feedback and snaps it closed without animating.
  view.syncs.length = 0;
  await act(async () => {
    resolveSubmit(true);
    await Promise.resolve();
  });
  assert.equal(inputBody.getBoundingClientRect().height, 0);
  assert.equal(inputTray.style.getPropertyValue(SLOT_HEIGHT), '0px');
  fireResize(inputBody, 0);
  assert.equal(animationsOn(inputTray).length, animsBeforeQuoteSubmit, 'no collapse animation when feedback clears');

  // 2. Interactive quote remove still animates smoothly.
  await act(async () => {
    addReplyQuote('tray-submit', 'remove me');
  });
  fireResize(inputBody, 32);
  const animsBeforeClick = animationsOn(inputTray).length;
  await act(async () => {
    view.host.querySelector('.composer-quote-remove').click();
  });
  assert.equal(inputBody.getBoundingClientRect().height, 0);
  assert.equal(inputTray.style.getPropertyValue(SLOT_HEIGHT), '32px', 'interactive remove holds height until motion');
  fireResize(inputBody, 0);
  assert.equal(animationsOn(inputTray).length, animsBeforeClick + 1);
  assert.equal(inputTray.hasAttribute('data-motion'), true);

  // 3. Attachment submit snaps immediately (cancelling in-flight motion) and syncs dockInset with 0px.
  const attach = async (name) => {
    const file = new File([new Uint8Array([137, 80, 78, 71])], name, { type: 'image/png' });
    const fileInput = view.host.querySelector('input[type="file"]');
    Object.defineProperty(fileInput, 'files', { configurable: true, value: [file] });
    await act(async () => {
      fileInput.dispatchEvent(new window.Event('change', { bubbles: true }));
    });
    await settleMicrotasks(6);
  };

  await attach('pic.png');
  assert.equal(view.host.querySelectorAll('.composer-attachments > *').length, 1);
  fireResize(inputBody, 40);
  const animsBeforeAttachSubmit = animationsOn(inputTray).length;
  const openAnim = animationsOn(inputTray).at(-1);
  view.syncs.length = 0;

  await act(async () => {
    view.host
      .querySelector('form.composer')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
  await settleMicrotasks(6);
  assert.equal(view.host.querySelectorAll('.composer-attachments > *').length, 0);
  assert.equal(openAnim.cancelled, true, 'in-flight open animation is cancelled on submit');
  assert.equal(inputTray.style.getPropertyValue(SLOT_HEIGHT), '0px');
  assert.equal(inputTray.hasAttribute('data-motion'), false);
  assert.equal(
    view.syncs.some((entry) => entry.options?.dockInset === true && entry.inputSlotHeight === '0px'),
    true,
    'dockInset resyncs after attachment tray snaps to 0px'
  );
  fireResize(inputBody, 0);
  assert.equal(animationsOn(inputTray).length, animsBeforeAttachSubmit);
  await act(async () => resolveSubmit(true));

  // 4. Interactive attachment remove still animates.
  await attach('keep-anim.png');
  fireResize(inputBody, 40);
  const animsBeforeRemove = animationsOn(inputTray).length;
  await act(async () => {
    view.host.querySelector('.attachment-card-remove').click();
  });
  fireResize(inputBody, 0);
  assert.equal(animationsOn(inputTray).length, animsBeforeRemove + 1);

  // 5. Combined reply quote + attachment submit snaps both even when the store and state updates flush in separate lanes.
  await act(async () => {
    addReplyQuote('tray-submit', 'paired quote');
  });
  await attach('paired.png');
  fireResize(inputBody, 72);
  const animsBeforePaired = animationsOn(inputTray).length;
  await act(async () => {
    view.host
      .querySelector('form.composer')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
  await settleMicrotasks(6);
  assert.equal(inputBody.getBoundingClientRect().height, 0);
  assert.equal(inputTray.style.getPropertyValue(SLOT_HEIGHT), '0px');
  fireResize(inputBody, 0);
  assert.equal(
    animationsOn(inputTray).length,
    animsBeforePaired,
    'combined quote + attachment submit must not animate'
  );
  await act(async () => resolveSubmit(true));

  // 6. Switching sessions before a feedback submit resolves must not cancel an animation in the new session.
  await act(async () => {
    addVisualizePin('tray-submit', samplePin('stale pin'));
  });
  fireResize(inputBody, 36);
  await act(async () => {
    view.host
      .querySelector('form.composer')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
  const resolveStale = resolveSubmit;
  await view.render({ sessionId: 'tray-other' });
  await act(async () => {
    addReplyQuote('tray-other', 'active quote');
  });
  fireResize(inputBody, 32);
  const otherAnim = animationsOn(inputTray).at(-1);
  assert.equal(otherAnim.cancelled, false);
  await act(async () => {
    resolveStale(true);
    await Promise.resolve();
  });
  assert.equal(otherAnim.cancelled, false, 'stale feedback consume from another session must not snap the active tray');
});

test('the composer text field eases to the textarea border box, and the dock with it, as lines come and go', async (t) => {
  const view = dockFixture(t);
  await view.render({ sessionId: 'field-ease' });
  const area = view.host.querySelector('form.composer textarea');
  const field = area.parentElement;
  keepWrittenHeight(field);
  assert.equal(field.classList.contains('composer-text-field'), true);
  const report = (blockSize, inlineSize = 400) => {
    for (const observer of [...resizeObservers]) {
      if (!observer.targets.has(area)) continue;
      // The content box leaves out the textarea's padding: the field takes the border box.
      observer.callback(
        [
          {
            target: area,
            contentRect: { width: inlineSize - 20, height: blockSize - 8 },
            borderBoxSize: [{ inlineSize, blockSize }],
          },
        ],
        observer
      );
    }
  };
  const onField = () => view.metrics.animations.filter((anim) => anim.target === field);
  // jsdom lays nothing out: the field mounts as a hidden one does (0×0), holding no height of 0px.
  assert.equal(field.style.height, '', 'a field mounted hidden holds no height');
  assert.equal(field.style.getPropertyValue(SLOT_HEIGHT), '');
  // Shown: taken at once, then held at its eased height.
  report(32);
  assert.equal(field.style.getPropertyValue(SLOT_HEIGHT), '32px');
  assert.equal(field.style.height, HELD, 'the field holds its eased height, in whole pixels');
  assert.equal(onField().length, 0);
  // A pasted block grows the field from where it was painted.
  report(152);
  assert.equal(onField().length, 1);
  assert.deepEqual(onField()[0].keyframes, [{ [SLOT_HEIGHT]: '32px' }, { [SLOT_HEIGHT]: '152px' }]);
  assert.equal(field.hasAttribute('data-motion'), true);
  assert.equal(field.style.height, HELD, 'the same whole-pixel hold while it eases');
  onField()[0].onfinish?.();
  assert.equal(field.hasAttribute('data-motion'), false);
  assert.equal(field.style.height, HELD, 'and at rest');
  // Shrunk by anything but a send (a block cut away): it eases back down too.
  report(32);
  assert.equal(onField().length, 2);
  assert.deepEqual(onField()[1].keyframes, [{ [SLOT_HEIGHT]: '152px' }, { [SLOT_HEIGHT]: '32px' }]);
  // A keystroke that keeps the line count starts nothing.
  onField()[1].onfinish?.();
  report(32);
  assert.equal(onField().length, 2);
  // A typed line break lands with the text's own layout: the field lets go of its height first and starts no motion.
  const setValue = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
  const type = (value, inputType) =>
    act(async () => {
      setValue.call(area, value);
      area.dispatchEvent(new window.InputEvent('input', { bubbles: true, inputType }));
    });
  await type('one\ntwo', 'insertLineBreak');
  assert.equal(field.style.height, RELEASED, 'released before the new line is laid out');
  report(56);
  assert.equal(onField().length, 2);
  assert.equal(field.style.getPropertyValue(SLOT_HEIGHT), '56px');
  assert.equal(field.style.height, HELD, 'held again once laid out');
  // Pasted lines keep the held height and ease.
  await type('one\ntwo\nthree\nfour', 'insertFromPaste');
  assert.equal(field.style.height, HELD);
  report(104);
  assert.equal(onField().length, 3);
  // Hidden under a docked card, the field holds no height, so it shows again at its own in the layout that shows it.
  report(0, 0);
  assert.equal(field.style.height, '', 'a hidden field keeps no stale height');
  report(104);
  assert.equal(field.style.height, HELD);
  assert.equal(field.style.getPropertyValue(SLOT_HEIGHT), '104px');
  assert.equal(onField().length, 3, 'shown again at once, with no motion');
});

test('IME composition at a fractional natural height keeps the text field on one whole-pixel height', async (t) => {
  const view = dockFixture(t);
  await view.render({ sessionId: 'field-ime' });
  const area = view.host.querySelector('form.composer textarea');
  const field = area.parentElement;
  keepWrittenHeight(field);
  const natural = 33.6;
  const whole = Math.round(natural);
  for (const observer of [...resizeObservers]) {
    if (!observer.targets.has(area)) continue;
    observer.callback(
      [
        {
          target: area,
          contentRect: { width: 380, height: natural - 8 },
          borderBoxSize: [{ inlineSize: 400, blockSize: natural }],
        },
      ],
      observer
    );
  }
  // The height the field takes, resolved as the engine would: released to its own, or held to the slot's.
  const resolved = () => {
    const held = field.style.height;
    if (held === RELEASED) return Math.round(natural);
    if (held === HELD) return Math.round(Number.parseFloat(field.style.getPropertyValue(SLOT_HEIGHT)));
    throw new Error(`unexpected held height ${held}`);
  };
  assert.equal(resolved(), whole);
  const setValue = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
  for (const value of ['ㅎ', '하', '한']) {
    await act(async () => {
      setValue.call(area, value);
      area.dispatchEvent(new window.InputEvent('input', { bubbles: true, inputType: 'insertCompositionText' }));
    });
    assert.equal(field.style.height, RELEASED, `released for ${value}`);
    assert.equal(resolved(), whole, `released for ${value}`);
    await act(async () => flushFrames());
    assert.equal(resolved(), whole, `one frame on for ${value}`);
    await act(async () => flushFrames());
    assert.equal(field.style.height, HELD, `held again for ${value}`);
    assert.equal(resolved(), whole, `held again at the same height for ${value}`);
  }
  assert.equal(field.hasAttribute('data-motion'), false);
});

test('a motion to a fractional height ends where the field rests, with no step on finish', async (t) => {
  const view = dockFixture(t);
  await view.render({ sessionId: 'field-fraction' });
  const area = view.host.querySelector('form.composer textarea');
  const field = area.parentElement;
  keepWrittenHeight(field);
  const report = (blockSize) => {
    for (const observer of [...resizeObservers]) {
      if (!observer.targets.has(area)) continue;
      observer.callback(
        [
          {
            target: area,
            contentRect: { width: 380, height: blockSize - 8 },
            borderBoxSize: [{ inlineSize: 400, blockSize }],
          },
        ],
        observer
      );
    }
  };
  // The held value resolved as the engine would, for a given --island-slot-height.
  const resolve = (held, slot) => {
    if (held === HELD) return Math.round(slot);
    throw new Error(`unexpected held height ${held}`);
  };
  report(42);
  report(69.6);
  const motion = view.metrics.animations.filter((anim) => anim.target === field).at(-1);
  assert.deepEqual(motion.keyframes, [{ [SLOT_HEIGHT]: '42px' }, { [SLOT_HEIGHT]: '69.6px' }]);
  assert.equal(field.hasAttribute('data-motion'), true);
  const lastFrame = resolve(field.style.height, Number.parseFloat(motion.keyframes[1][SLOT_HEIGHT]));
  motion.onfinish?.();
  assert.equal(field.hasAttribute('data-motion'), false);
  const rest = resolve(field.style.height, Number.parseFloat(field.style.getPropertyValue(SLOT_HEIGHT)));
  assert.equal(rest, 70);
  assert.equal(lastFrame, rest, 'the last motion frame is the resting height');
});

test('a sent draft clears the text field in the send commit, with no easing for the transcript to ride', async (t) => {
  const view = dockFixture(t);
  await view.render({ sessionId: 'field-send' });
  const area = view.host.querySelector('form.composer textarea');
  const field = area.parentElement;
  keepWrittenHeight(field);
  const report = (blockSize, inlineSize = 400) => {
    for (const observer of [...resizeObservers]) {
      if (!observer.targets.has(area)) continue;
      observer.callback(
        [
          {
            target: area,
            contentRect: { width: inlineSize - 20, height: blockSize - 8 },
            borderBoxSize: [{ inlineSize, blockSize }],
          },
        ],
        observer
      );
    }
  };
  const onField = () => view.metrics.animations.filter((anim) => anim.target === field);
  report(32);
  const setValue = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
  await act(async () => {
    setValue.call(area, 'one\ntwo\nthree');
    area.dispatchEvent(new window.InputEvent('input', { bubbles: true, inputType: 'insertFromPaste' }));
  });
  report(80);
  onField().at(-1)?.onfinish?.();
  const before = onField().length;
  await act(async () => {
    view.host
      .querySelector('form.composer')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
  await settleMicrotasks(6);
  assert.equal(area.value, '', 'the draft cleared');
  assert.equal(field.style.height, RELEASED, 'released before the cleared draft is laid out');
  report(32);
  assert.equal(onField().length, before, 'no motion for the cleared draft');
  assert.equal(field.hasAttribute('data-motion'), false);
  assert.equal(field.style.getPropertyValue(SLOT_HEIGHT), '32px');
});

test('an engine without calc-size() releases the text field to auto on a typed line break and on send', async (t) => {
  // jsdom's style parser drops calc-size() as such an engine does: no keepWrittenHeight here.
  const view = dockFixture(t);
  await view.render({ sessionId: 'field-no-calc-size' });
  const area = view.host.querySelector('form.composer textarea');
  const field = area.parentElement;
  const report = (blockSize) => {
    for (const observer of [...resizeObservers]) {
      if (!observer.targets.has(area)) continue;
      observer.callback(
        [{ target: area, contentRect: { width: 380, height: blockSize - 8 }, borderBoxSize: [{ inlineSize: 400, blockSize }] }],
        observer
      );
    }
  };
  report(32);
  assert.equal(field.style.height, HELD);
  const setValue = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
  await act(async () => {
    setValue.call(area, 'one\ntwo');
    area.dispatchEvent(new window.InputEvent('input', { bubbles: true, inputType: 'insertLineBreak' }));
  });
  assert.equal(field.style.height, '', 'a typed line break leaves no stale lock');
  report(56);
  assert.equal(field.style.height, HELD);
  await act(async () => {
    view.host
      .querySelector('form.composer')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
  await settleMicrotasks(6);
  assert.equal(area.value, '', 'the draft cleared');
  assert.equal(field.style.height, '', 'a send leaves no stale lock');
});

test('ConversationComposerDock snaps the queue tray on promotion to settled or steer, not on cancel', async (t) => {
  const view = dockFixture(t);
  await view.render({ sessionId: 'q-sess', busy: true });
  // Direct children of .composer-region with .composer-tray: [quotaCard, btw, queue+undo].
  const queueTray = view.host.querySelectorAll('.composer-region > .composer-tray')[2];
  const queueBody = queueTray.querySelector('.composer-tray-body');
  const animationsOnQueue = () => view.metrics.animations.filter((anim) => anim.target === queueTray);
  const heldItem = (id, steer = 'held') => ({
    id,
    kind: 'user',
    text: `queued ${id}`,
    pending: true,
    accepted: true,
    submittedAt: 1,
    queuedBehindTurn: true,
    steer,
  });

  // Add held item -> animates.
  const q1 = heldItem('q1');
  await view.render({ sessionId: 'q-sess', busy: true, heldItems: [q1], steerItems: [q1] });
  fireResize(queueBody, 40);
  assert.equal(animationsOnQueue().length, 1);

  // Cancel/hide while steerItems still lists q1 as held -> animates smoothly (no snap).
  await view.render({ sessionId: 'q-sess', busy: true, heldItems: [], steerItems: [q1] });
  assert.equal(queueTray.style.getPropertyValue(SLOT_HEIGHT), '40px');
  fireResize(queueBody, 0);
  assert.equal(animationsOnQueue().length, 2);

  // Add q2, then promote into settledItems -> snaps synchronously to 0px and resyncs dockInset.
  const q2 = heldItem('q2');
  await view.render({ sessionId: 'q-sess', busy: true, heldItems: [q2], steerItems: [q2] });
  fireResize(queueBody, 40);
  const beforeSettledPromote = animationsOnQueue().length;
  view.syncs.length = 0;
  await view.render({
    sessionId: 'q-sess',
    busy: true,
    heldItems: [],
    steerItems: [],
    settledItems: [{ id: 'q2', kind: 'user', text: 'queued q2' }],
  });
  assert.equal(queueTray.style.getPropertyValue(SLOT_HEIGHT), '0px');
  assert.equal(
    view.syncs.some((entry) => entry.options?.dockInset === true && entry.queueSlotHeight === '0px'),
    true
  );
  fireResize(queueBody, 0);
  assert.equal(animationsOnQueue().length, beforeSettledPromote);

  // Add q3, then promote via Send now (steer becomes 'pending') -> snaps synchronously to 0px.
  const q3 = heldItem('q3');
  await view.render({ sessionId: 'q-sess', busy: true, heldItems: [q3], steerItems: [q3] });
  fireResize(queueBody, 40);
  const beforeSteerPromote = animationsOnQueue().length;
  await view.render({
    sessionId: 'q-sess',
    busy: true,
    heldItems: [],
    steerItems: [{ ...q3, steer: 'pending' }],
  });
  assert.equal(queueTray.style.getPropertyValue(SLOT_HEIGHT), '0px');
  fireResize(queueBody, 0);
  assert.equal(animationsOnQueue().length, beforeSteerPromote);
});

test('ComposerDock snaps the goal island closed and resyncs dockInset when goalSubmissionId retires a completed goal', async (t) => {
  const host = document.createElement('div');
  document.body.append(host);
  const metrics = attachDynamicTrayMetrics();
  const root = createRoot(host);
  const syncs = [];
  const unregister = registerTranscriptWidthSync((options) => {
    const slot = host.querySelector('.composer-island-slot');
    syncs.push({
      options,
      presence: slot?.getAttribute('data-presence'),
      height: slot?.style.getPropertyValue(SLOT_HEIGHT),
    });
  });
  t.after(async () => {
    unregister();
    await act(async () => root.unmount());
    metrics.restore();
    host.remove();
    frames.clear();
  });

  const completedGoal = { id: 'g1', status: 'complete', title: 'Done' };
  function GoalSeg({ goal }) {
    const visible = useGoalAfterSubmission(goal, 'goal-dock-1');
    return visible ? React.createElement('div', { className: 'session-goal-island' }, visible.title) : null;
  }

  const renderDock = ({ goalSubmissionId = '', goal = completedGoal, approval = null, islandHidden = false } = {}) =>
    act(async () =>
      root.render(
        React.createElement(
          ComposerDock,
          {
            sessionId: 'goal-dock-1',
            reviewSessionId: 'goal-dock-1',
            goalSubmissionId,
            goalIsland: goal ? React.createElement(GoalSeg, { goal }) : null,
            approval,
            islandHidden,
            showProjectSelector: false,
            agentMode: true,
            reviewItems: [],
            reviewActive: true,
            reviewBusy: false,
            reviewCwd: '',
          },
          React.createElement('form', { className: 'composer' })
        )
      )
    );

  const originalOffsetHeight = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, 'offsetHeight');
  Object.defineProperty(window.HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get() {
      if (this.classList?.contains('composer-island-stage')) {
        return this.querySelector('.session-goal-island, .composer-island-approval') ? 46 : 0;
      }
      return originalOffsetHeight?.get ? originalOffsetHeight.get.call(this) : 0;
    },
  });
  t.after(() => {
    if (originalOffsetHeight) Object.defineProperty(window.HTMLElement.prototype, 'offsetHeight', originalOffsetHeight);
    else delete window.HTMLElement.prototype.offsetHeight;
  });

  await renderDock({ goalSubmissionId: '' });
  const slot = host.querySelector('.composer-island-slot');
  await act(async () => flushFrames());
  assert.equal(slot.getAttribute('data-presence'), 'open');
  assert.equal(slot.style.getPropertyValue(SLOT_HEIGHT), '46px');

  syncs.length = 0;
  await renderDock({ goalSubmissionId: 'sub-1' });
  assert.equal(host.querySelector('.session-goal-island'), null);
  assert.equal(slot.getAttribute('data-presence'), 'closed');
  assert.equal(slot.style.getPropertyValue(SLOT_HEIGHT), '0px');
  assert.equal(
    syncs.some((entry) => entry.options?.dockInset === true && entry.presence === 'closed' && entry.height === '0px'),
    true,
    'ComposerDock resyncs dockInset after the island collapses synchronously'
  );

  // Non-submit close (goal becomes null with unchanged goalSubmissionId) keeps the grace hold.
  await renderDock({ goalSubmissionId: '', goal: completedGoal });
  assert.equal(slot.getAttribute('data-presence'), 'open');
  syncs.length = 0;
  await renderDock({ goalSubmissionId: '', goal: null });
  assert.equal(slot.getAttribute('data-presence'), 'grace');
  assert.equal(syncs.length, 0);

  // When islandHidden is true, a goalSubmissionId change does not snap-close an unrelated approval's grace.
  await renderDock({
    goalSubmissionId: 'sub-1',
    goal: completedGoal,
    approval: React.createElement('div', { className: 'approval-prompt' }, 'Allow'),
    islandHidden: true,
  });
  await act(async () => flushFrames());
  assert.equal(slot.getAttribute('data-presence'), 'open');
  syncs.length = 0;
  await renderDock({ goalSubmissionId: 'sub-2', goal: completedGoal, approval: null, islandHidden: true });
  assert.equal(slot.getAttribute('data-presence'), 'grace');
  assert.equal(syncs.length, 0);
});
