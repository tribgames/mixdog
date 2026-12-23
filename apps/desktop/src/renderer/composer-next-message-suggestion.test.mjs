import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';
import { followContentDigests } from './test-support/content-digests.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true, url: 'https://mixdog.test/' },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'sessionStorage', 'localStorage'],
  globals: {
    // A take is read as Node's Blob (jsdom's has no arrayBuffer).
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
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
test.after(() => restore());
Object.defineProperty(window.navigator, 'userAgent', { value: 'Electron' });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView = () => {};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { Composer } = await import('./Composer.tsx');
const { SurfaceActiveContext } = await import('./surface-activity.ts');
const { addReplyQuote, removeReplyQuote } = await import('./reply-quotes.ts');
const { setVisualizeChoice } = await import('./visualize-feedback-store.ts');
const { _setDictationClockForTest } = await import('./use-composer-dictation.ts');
const { getNextMessageSuggestion, setNextMessageSuggestion } = await import('./next-message-suggestion-preference.ts');

const GUESS = 'run the tests';
const asks = [];
const submitted = [];
window.mixdogDesktop = {
  invokeCapability: async (request) => {
    if (request.capability === 'askSide') {
      return new Promise((resolve) => asks.push(() => resolve({ value: { text: GUESS } })));
    }
    if (request.capability === 'getVoiceStatus') return { value: { installed: true, enabled: true } };
    if (request.capability === 'transcribeAudio') return { value: 'spoken words' };
    if (request.capability === 'skillsStatus') return { value: { skills: [] } };
    return { value: {} };
  },
  readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: { skills: [] } })),
  searchProjectFiles: async () => [],
  rendererDiagnostic() {},
};

const composerProps = (id, overrides = {}) => ({
  turnBusy: false,
  commandBusy: false,
  transitioning: false,
  focusRequest: 0,
  historyScope: id,
  identityScope: id,
  recoveryScope: id,
  sessionId: id,
  projectScope: 'C:/project',
  hasConversation: true,
  provider: 'openai-oauth',
  model: 'test-model',
  effort: 'medium',
  fast: false,
  fastCapable: false,
  paneActive: true,
  submit: async (content) => {
    submitted.push(content);
    return true;
  },
  abort: async () => {},
  invokeResult: (action) => action(),
  applySnapshot() {},
  onNewTask() {},
  onResumeSession() {},
  onOpenSessions() {},
  onOpenProjects() {},
  onOpenSettings() {},
  onOpenCommandSurface() {},
  dropTargetRef: { current: null },
  ...overrides,
});

const field = () => document.querySelector('textarea');
const shown = () => document.querySelector('.composer-suggestion')?.textContent ?? '';
const digestsSettled = followContentDigests();
const settle = async (ms = 30) => {
  await act(async () => new Promise((resolve) => window.setTimeout(resolve, ms)));
  await digestsSettled();
};
const type = (value) =>
  act(async () => {
    const input = field();
    input.focus();
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input, value);
    input.setSelectionRange(value.length, value.length);
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
const press = (key) =>
  act(async () => {
    field().dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  });
/** One finger from (20, 20) moved by dx, dy and lifted, on the composer field. */
const swipe = (dx, dy) =>
  act(async () => {
    const touch = (x, y) => ({ identifier: 1, clientX: x, clientY: y });
    const send = (type, touches, changed) => {
      const event = new window.Event(type, { bubbles: true, cancelable: true });
      Object.defineProperties(event, { touches: { value: touches }, changedTouches: { value: changed } });
      field().dispatchEvent(event);
    };
    const start = touch(20, 20);
    const end = touch(20 + dx, 20 + dy);
    send('touchstart', [start], [start]);
    send('touchmove', [end], [end]);
    send('touchend', [], [end]);
  });
const submitForm = () =>
  act(async () => {
    document
      .querySelector('form.composer')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
const answer = () =>
  act(async () => {
    for (const resolve of asks.splice(0)) resolve();
    await new Promise((resolve) => window.setTimeout(resolve, 0));
  });

function mountComposer(id) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const render = (overrides = {}, active = true) =>
    act(async () =>
      root.render(
        React.createElement(
          SurfaceActiveContext.Provider,
          { value: active },
          React.createElement(Composer, composerProps(id, overrides))
        )
      )
    );
  return {
    render,
    /** A turn of the session runs and ends; its guess is asked, not yet answered. */
    finishTurn: async () => {
      await render({ turnBusy: true });
      await render({ turnBusy: false });
      await settle();
    },
    cleanup: async () => {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test('the suggestion is off until a saved choice turns it on, and a saved off stays off', () => {
  const key = 'mixdog.desktop.next-message-suggestion.v1';
  window.localStorage.removeItem(key);
  assert.equal(getNextMessageSuggestion(), false, 'off by default');
  window.localStorage.setItem(key, 'on');
  assert.equal(getNextMessageSuggestion(), true, 'a saved on is honoured');
  window.localStorage.setItem(key, 'off');
  assert.equal(getNextMessageSuggestion(), false, 'a saved off is honoured');
});

test('a turn that ends while the user drafts is guessed; the guess shows only on an empty composer, and Tab takes it only then', async () => {
  setNextMessageSuggestion(true);
  const view = mountComposer('suggest-drafting');
  try {
    await view.render({ turnBusy: true });
    await type('half a thought');
    await view.render({ turnBusy: false });
    await settle();
    assert.equal(asks.length, 1, 'asked at the turn end although a draft is open');
    await answer();
    assert.equal(shown(), '', 'hidden while the draft holds text');
    await press('Tab');
    await press('ArrowRight');
    assert.equal(field().value, 'half a thought', 'Tab and → take nothing while it hides');

    await type('');
    assert.equal(shown(), GUESS, 'an emptied composer shows it');
    await type('x');
    assert.equal(shown(), '', 'typing hides it again');
    await type('');
    assert.equal(shown(), GUESS);
    await press('Tab');
    assert.equal(field().value, GUESS, 'Tab on the empty composer takes it');
    assert.equal(shown(), '');
  } finally {
    await view.cleanup();
  }
});

test('the suggestion is a one-line ghost over the empty field: no badge, no placeholder, a hidden button for screen readers', async () => {
  setNextMessageSuggestion(true);
  const view = mountComposer('suggest-ghost');
  try {
    // No conversation yet, so the composer has a normal placeholder to blank.
    await view.render({ hasConversation: false });
    const normal = field().placeholder;
    assert.notEqual(normal, '');
    await view.render({ hasConversation: false, turnBusy: true });
    await view.render({ hasConversation: false });
    await settle();
    await answer();
    const ghost = document.querySelector('.composer-text-field > .composer-suggestion');
    assert.ok(ghost, 'the ghost sits in the text field');
    assert.equal(ghost.getAttribute('aria-hidden'), 'true');
    assert.equal(ghost.querySelector(':scope > span')?.textContent, GUESS);
    assert.equal(document.querySelector('.composer-suggestion-accept'), null, 'no Tab / Use badge');
    assert.equal(field().placeholder, '', 'the normal placeholder is blank while it shows');
    const takeButton = () => document.querySelector('.composer-text-field > button');
    assert.equal(takeButton()?.className, 'sr-only', 'the only button in the field is visually hidden');
    assert.equal(takeButton().textContent, `Use suggestion: ${GUESS}`);
    assert.equal(takeButton().tabIndex, -1, 'out of the Tab order: Tab in the field still takes it');

    const css = readFileSync(new URL('./desktop/15-composer.css', import.meta.url), 'utf8');
    const line = css.match(/\.composer-suggestion > span \{([^}]*)\}/)?.[1] ?? '';
    assert.match(line, /white-space: nowrap;/, 'one line');
    assert.match(line, /text-overflow: ellipsis;/, 'cut with an ellipsis');
    assert.match(line, /overflow: hidden;/);

    await type('x');
    assert.equal(document.querySelector('.composer-suggestion'), null);
    assert.equal(takeButton(), null, 'the hidden button leaves with it');
    assert.equal(field().placeholder, normal, 'the normal placeholder returns');

    await type('');
    assert.equal(shown(), GUESS);
    await act(async () => takeButton().click());
    assert.equal(field().value, GUESS, 'activating the hidden button takes it');
    assert.equal(document.activeElement, field(), 'and leaves the caret in the field');
    assert.equal(takeButton(), null);
  } finally {
    await view.cleanup();
  }
});

test('a rightward touch swipe across the field takes the suggestion; short, vertical or leftward swipes and an empty field do nothing', async () => {
  setNextMessageSuggestion(true);
  const view = mountComposer('suggest-swipe');
  try {
    await view.render();
    await swipe(120, 0);
    assert.equal(field().value, '', 'no suggestion: nothing to take');

    await view.finishTurn();
    await answer();
    assert.equal(shown(), GUESS);
    await swipe(30, 0);
    await swipe(60, 80);
    await swipe(-120, 0);
    assert.equal(field().value, '', 'a short, vertical or leftward swipe takes nothing');
    assert.equal(shown(), GUESS, 'and leaves it shown');

    await swipe(120, 10);
    assert.equal(field().value, GUESS, 'a right swipe takes it, as Tab does');
    assert.equal(shown(), '');
  } finally {
    await view.cleanup();
  }
});

test('a send clears the suggestion whatever carries the message: typed words or a quoted passage alone', async () => {
  setNextMessageSuggestion(true);
  const id = 'suggest-send';
  const view = mountComposer(id);
  try {
    await view.render();
    await view.finishTurn();
    await answer();
    assert.equal(shown(), GUESS);
    await type('go on');
    await submitForm();
    await settle();
    assert.equal(field().value, '');
    assert.equal(shown(), '', 'a typed send does not bring it back before the turn starts');

    await view.finishTurn();
    await answer();
    assert.equal(shown(), GUESS);
    const before = submitted.length;
    await act(async () => void addReplyQuote(id, 'the quoted passage'));
    await submitForm();
    await settle();
    assert.equal(submitted.length, before + 1, 'the quote was sent alone');
    assert.equal(shown(), '', 'a quote-only send clears it');
  } finally {
    await view.cleanup();
  }
});

test('a voice take sent from the empty composer clears the suggestion', async () => {
  setNextMessageSuggestion(true);
  let clock = 0;
  _setDictationClockForTest(() => (clock += 1_000));
  const track = { muted: false, stop() {}, addEventListener() {}, removeEventListener() {} };
  const stream = { getTracks: () => [track], getAudioTracks: () => [track] };
  let resolveMic;
  const recorders = [];
  globalThis.MediaRecorder = class {
    static isTypeSupported() {
      return true;
    }
    mimeType = 'audio/webm;codecs=opus';
    state = 'inactive';
    constructor() {
      recorders.push(this);
    }
    start() {
      this.state = 'recording';
      this.ondataavailable({ data: new Blob(['spoken words']) });
    }
    stop() {
      this.state = 'inactive';
      this.onstop();
    }
  };
  Object.defineProperty(window.navigator, 'mediaDevices', {
    configurable: true,
    value: { getUserMedia: () => new Promise((resolve) => (resolveMic = resolve)) },
  });
  const view = mountComposer('suggest-voice');
  try {
    await view.render();
    await settle();
    await view.finishTurn();
    await answer();
    assert.equal(shown(), GUESS);
    const before = submitted.length;
    await act(async () => document.querySelector('.composer-mic').click());
    await act(async () => resolveMic(stream));
    await act(async () => {
      recorders[0].onstart();
      await new Promise((resolve) => window.setTimeout(resolve, 0));
    });
    assert.equal(shown(), '', 'hidden while dictating');
    assert.equal(document.querySelector('.send-button').getAttribute('aria-label'), 'Stop dictation and send');
    await act(async () => document.querySelector('.send-button').click());
    await settle(60);
    assert.equal(submitted.length, before + 1, 'the take was sent');
    assert.equal(field().value, '');
    assert.equal(shown(), '', 'the voice send clears it');
  } finally {
    await view.cleanup();
    delete globalThis.MediaRecorder;
    _setDictationClockForTest();
  }
});

test('leaving a retained conversation forgets its suggestion and the answer on its way', async () => {
  setNextMessageSuggestion(true);
  const view = mountComposer('suggest-retained');
  try {
    await view.render();
    await view.finishTurn();
    await answer();
    assert.equal(shown(), GUESS);
    await type('typed over');
    await view.render({}, false);
    await view.render({}, true);
    await type('');
    assert.equal(shown(), '', 'the old suggestion does not come back after a return');

    await view.finishTurn();
    await view.render({}, false);
    await answer();
    await view.render({}, true);
    assert.equal(shown(), '', 'an answer that arrives while the conversation is retained is not shown');
  } finally {
    await view.cleanup();
  }
});

test('queued quotes or visualize feedback keep the emptied composer from showing or taking the suggestion', async () => {
  setNextMessageSuggestion(true);
  const id = 'suggest-queued';
  const choice = { tabId: 't', tabLabel: 'Mock', pane: 0, file: 'a.html', group: 'g', choice: 'one', label: 'One' };
  const view = mountComposer(id);
  try {
    await view.render({ turnBusy: true });
    await type('drafting');
    await view.render({ turnBusy: false });
    await settle();
    await answer();
    await act(async () => void addReplyQuote(id, 'the quoted passage'));
    await type('');
    assert.equal(shown(), '', 'a queued quote is a message of its own');
    await press('Tab');
    assert.equal(field().value, '', 'Tab takes nothing beside it');
    await act(async () => removeReplyQuote(id, 0));
    assert.equal(shown(), GUESS);

    await act(async () => void setVisualizeChoice(id, choice, true));
    assert.equal(shown(), '', 'queued feedback is a message of its own');
    await press('ArrowRight');
    assert.equal(field().value, '', '→ takes nothing beside it');
  } finally {
    setVisualizeChoice(id, choice, false);
    await view.cleanup();
  }
});

test('an attachment that lands after Enter on the empty composer is sent and clears the suggestion', async () => {
  setNextMessageSuggestion(true);
  const view = mountComposer('suggest-late-chip');
  try {
    await view.render();
    await view.finishTurn();
    await answer();
    assert.equal(shown(), GUESS);
    const before = submitted.length;
    const file = new File(['png'], 'shot.png', { type: 'image/png' });
    const paste = new window.Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(paste, 'clipboardData', {
      value: {
        items: [{ kind: 'file', type: file.type, getAsFile: () => file }],
        files: [file],
        types: [file.type],
        getData: () => '',
      },
    });
    await act(async () => {
      field().dispatchEvent(paste);
      document
        .querySelector('form.composer')
        .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
    await settle(60);
    assert.equal(submitted.length, before + 1, 'the press went out once the chip landed');
    assert.equal(shown(), '', 'the attachment-only send clears it');
  } finally {
    await view.cleanup();
  }
});

test('a file that lands as its path after Enter on the empty composer is sent and clears the suggestion', async () => {
  setNextMessageSuggestion(true);
  const view = mountComposer('suggest-late-path');
  window.mixdogDesktop.folderPathForFile = () => 'C:/project/big.png';
  try {
    await view.render();
    await view.finishTurn();
    await answer();
    assert.equal(shown(), GUESS);
    const before = submitted.length;
    const file = new File([new Uint8Array(13 * 1024 * 1024)], 'big.png', { type: 'image/png' });
    const paste = new window.Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(paste, 'clipboardData', {
      value: {
        items: [{ kind: 'file', type: file.type, getAsFile: () => file }],
        files: [file],
        types: [file.type],
        getData: () => '',
      },
    });
    await act(async () => {
      field().dispatchEvent(paste);
      document
        .querySelector('form.composer')
        .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
    await settle(60);
    assert.equal(submitted.length, before + 1, 'the press went out once the path landed');
    assert.equal(shown(), '', 'the path-only send clears it');
  } finally {
    delete window.mixdogDesktop.folderPathForFile;
    await view.cleanup();
  }
});
