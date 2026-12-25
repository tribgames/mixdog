import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';

// Audio and video in the composer when the selected model is known not to take them, and when only the core knows.
const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true, url: 'https://mixdog.test/' },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'CustomEvent', 'sessionStorage'],
  globals: {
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
const sections = toolModulesSource();
sections.publishSection('agents', []);
let mixyModel = '';
window.mixdogDesktop = {
  sections: sections.sections,
  invokeCapability: async ({ capability }) => {
    if (capability === 'getVoiceStatus') return { value: { installed: false } };
    if (capability === 'getLeadStatus')
      return { value: { created: true, route: { provider: 'openai', model: mixyModel } } };
    return { value: { skills: [] } };
  },
  readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: { skills: [] } })),
  searchProjectFiles: async () => [],
  rendererDiagnostic() {},
};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { Composer } = await import('./Composer.tsx');
const { DesktopToastRegion, DESKTOP_TOAST_DISMISS_EVENT, DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');
const { writeCachedModelCatalog } = await import('./model-catalog-cache.ts');
const { publishAgentRooms } = await import('./agent-room-store.ts');
const { announceSetupChange } = await import('./setup-change-refresh.ts');
const { mediaModelRefusal, roomMediaRefusal } = await import('./composer-media-model.ts');
const { default: i18n } = await import('./i18n.ts');

const row = (model, flags = {}) => ({ provider: 'openai', model, display: model, ...flags });
const CATALOG = [
  row('deaf', { supportsAudioInput: false, supportsVideoInput: false }),
  row('hears', { supportsAudioInput: true, supportsVideoInput: false }),
  row('unknown'),
];
const memo = { kind: 'media', mimeType: 'audio/mpeg', name: 'memo.mp3' };
const clip = { kind: 'media', mimeType: 'video/mp4', name: 'clip.mp4' };

test('the refusal names the model and the files it cannot take, only when its listing says so', async (t) => {
  writeCachedModelCatalog(CATALOG);
  assert.equal(mediaModelRefusal([memo], 'openai', 'hears'), '');
  assert.equal(mediaModelRefusal([memo, clip], 'openai', 'unknown'), '');
  assert.equal(mediaModelRefusal([{ ...memo, kind: 'pdf' }], 'openai', 'deaf'), '');
  assert.equal(
    mediaModelRefusal([memo, clip], 'openai', 'hears'),
    "hears can't take video. Choose another model or remove clip.mp4."
  );
  i18n.addResourceBundle(
    'ko',
    'translation',
    JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'))
  );
  t.after(() => i18n.changeLanguage('en'));
  await i18n.changeLanguage('ko');
  assert.equal(
    mediaModelRefusal([memo], 'openai', 'deaf'),
    'deaf는 오디오를 지원하지 않습니다. 다른 모델을 선택하거나 memo.mp3을 제거하세요.'
  );
  assert.equal(
    mediaModelRefusal([memo, clip], 'openai', 'deaf'),
    'deaf는 오디오와 동영상을 지원하지 않습니다. 다른 모델을 선택하거나 memo.mp3, clip.mp4를 제거하세요.'
  );
});

test('a room refuses only what no member who gets the message can take', () => {
  writeCachedModelCatalog([...CATALOG, row('sees', { supportsAudioInput: false, supportsVideoInput: true })]);
  const routes = (...models) => models.map((model) => ({ provider: 'openai', model }));
  assert.equal(roomMediaRefusal([memo], routes('deaf', 'hears')), '');
  assert.equal(roomMediaRefusal([memo], routes('deaf', 'unknown')), '');
  assert.equal(
    roomMediaRefusal([memo], [...routes('deaf'), {}]),
    '',
    'a member whose model is not known yet may take it'
  );
  assert.equal(roomMediaRefusal([memo], []), '');
  assert.equal(
    roomMediaRefusal([memo, clip], routes('deaf', 'hears')),
    'No member who gets this message can take clip.mp4. Remove it, or call another member.'
  );
  // Each member is sent every file of the message or none.
  assert.equal(
    roomMediaRefusal([memo, clip], routes('hears', 'sees')),
    'No member who gets this message can take memo.mp3, clip.mp4. Remove it, or call another member.'
  );
});

const baseProps = {
  turnBusy: false,
  commandBusy: false,
  transitioning: false,
  focusRequest: 0,
  projectScope: 'C:/project',
  hasConversation: true,
  provider: 'openai',
  effort: 'medium',
  fast: false,
  fastCapable: false,
  paneActive: true,
  abort: async () => ({}),
  invokeResult: (action) => action(),
  applySnapshot() {},
  onNewTask() {},
  onResumeSession() {},
  onOpenSessions() {},
  onOpenProjects() {},
  onOpenSettings() {},
  onOpenCommandSurface() {},
  dropTargetRef: { current: null },
};

async function mount(t, id, submit) {
  writeCachedModelCatalog(CATALOG);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const render = (model) =>
    act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(Composer, {
            ...baseProps,
            historyScope: id,
            identityScope: id,
            recoveryScope: id,
            sessionId: id,
            submit,
            model,
          }),
          React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} })
        )
      )
    );
  const field = () => host.querySelector('textarea');
  const chips = () => [...host.querySelectorAll('.attachment-card')].map((card) => card.textContent);
  const settle = async (done) => {
    for (let turn = 0; turn < 50 && !done(); turn += 1) await act(async () => new Promise(setImmediate));
  };
  return {
    host,
    render,
    chips,
    settle,
    draft: () => field().value,
    status: () => host.querySelector('.composer-skill-status')?.textContent ?? '',
    async type(text) {
      await act(async () => {
        Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(field(), text);
        field().dispatchEvent(new window.Event('input', { bubbles: true }));
      });
    },
    async attach(file) {
      const input = host.querySelector('input[type="file"]');
      Object.defineProperty(input, 'files', { configurable: true, value: [file] });
      const before = chips().length;
      await act(async () => input.dispatchEvent(new window.Event('change', { bubbles: true })));
      await settle(() => chips().length > before);
      assert.equal(chips().length, before + 1);
    },
    send: () =>
      act(async () =>
        host
          .querySelector('form.composer')
          .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
      ),
  };
}

async function toastOf(action) {
  const raised = new Promise((resolve) => window.addEventListener(DESKTOP_TOAST_EVENT, resolve, { once: true }));
  await action();
  await raised;
  await act(async () => {});
  return [...document.querySelectorAll('.mx-toast')].at(-1).textContent;
}

const mp3 = () => new File(['ID3'], 'memo.mp3', { type: 'audio/mpeg' });

test('a model known not to take audio blocks the send at once and keeps the draft, until another model is chosen', async (t) => {
  const sent = [];
  const composer = await mount(t, 'media-blocked', async (content) => {
    sent.push(content);
    return true;
  });
  await composer.render('deaf');
  await composer.type('what is said here?');
  await composer.attach(mp3());
  const reason = "deaf can't take audio. Choose another model or remove memo.mp3.";
  assert.equal(composer.status(), reason);
  assert.match(await toastOf(composer.send), new RegExp(reason.replaceAll('.', '\\.')));
  assert.deepEqual(sent, []);
  assert.equal(composer.draft(), 'what is said here?');
  assert.equal(composer.chips().length, 1);

  await composer.render('hears');
  assert.equal(composer.status(), '');
  await composer.send();
  await composer.settle(() => sent.length > 0);
  assert.deepEqual(sent, [
    [
      { type: 'text', text: 'what is said here?\n[File #1: memo.mp3]' },
      { type: 'file', data: Buffer.from('ID3').toString('base64'), mimeType: 'audio/mpeg', filename: 'memo.mp3' },
    ],
  ]);
  assert.equal(composer.chips().length, 0);
});

test('in a room the members who get the message decide, not the model of the pane', async (t) => {
  const bot = (id, model) => ({ id, label: id, custom: true, kind: 'bot', route: { provider: 'openai', model } });
  sections.publishSection('agents', [bot('ann', 'deaf'), bot('bob', 'hears')]);
  const openRoom = (members) =>
    act(async () =>
      publishAgentRooms([
        {
          id: 'room-log',
          agentRoom: { id: 'r1', name: 'Room', members, maxRounds: 1, maxMessages: 6, shareTools: false },
        },
      ])
    );
  t.after(() => act(async () => publishAgentRooms([])));
  await openRoom(['ann', 'bob']);
  const sent = [];
  const composer = await mount(t, 'room-log', async (content) => {
    sent.push(content);
    return true;
  });
  await composer.render('deaf');
  await composer.attach(mp3());
  assert.equal(composer.status(), '', 'bob takes it');
  await composer.type('/ask ann what is said?');
  const refused = 'No member who gets this message can take memo.mp3. Remove it, or call another member.';
  assert.equal(composer.status(), refused);
  assert.ok((await toastOf(composer.send)).includes(refused));
  assert.deepEqual(sent, []);

  await composer.type('what is said?');
  mixyModel = 'deaf';
  await openRoom(['ann', 'lead']);
  await composer.settle(() => composer.status() !== '');
  assert.equal(composer.status(), refused);
  mixyModel = 'hears';
  await act(async () => announceSetupChange('settings_changed'));
  await composer.settle(() => composer.status() === '');
  assert.equal(composer.status(), '');
  await composer.send();
  await composer.settle(() => sent.length > 0);
  assert.equal(sent.length, 1);
});

test('removing the file, or a listing that now takes it, lifts the block', async (t) => {
  const composer = await mount(t, 'media-removed', async () => true);
  await composer.render('deaf');
  await composer.attach(mp3());
  assert.notEqual(composer.status(), '');
  await act(async () => writeCachedModelCatalog([row('deaf', { supportsAudioInput: true })]));
  assert.equal(composer.status(), '');
  await act(async () => writeCachedModelCatalog(CATALOG));
  assert.notEqual(composer.status(), '');
  await act(async () => composer.host.querySelector('.attachment-card-remove').click());
  assert.equal(composer.status(), '');
});

for (const [code, headline] of [
  ['media-model-unknown', "This model isn't known to take audio or video."],
  ['media-too-long', 'An attached audio or video file is too long for this model.'],
  [
    'media-file-access',
    "An attached file of this type can only be read from disk, and this session doesn't allow that.",
  ],
  ['media-codec', ''],
]) {
  test(`a send the core refuses with ${code} says why and brings the draft back whole`, async (t) => {
    const words = 'memo.mp3 was not sent to unknown: the core said so.';
    const composer = await mount(t, `refused-${code}`, async () => {
      throw Object.assign(new Error(words), { code });
    });
    await composer.render('unknown');
    await composer.type('listen');
    await composer.attach(mp3());
    assert.equal(composer.status(), '');
    let raised;
    window.addEventListener(DESKTOP_TOAST_EVENT, (event) => (raised = event.detail), { once: true });
    const text = await toastOf(composer.send);
    assert.ok(text.includes(headline || words), text);
    assert.equal(raised.text, headline || words);
    assert.equal(raised.details, headline ? words : undefined, 'the core names the file and its limits');
    await composer.settle(() => composer.chips().length > 0);
    assert.equal(composer.draft(), 'listen');
    assert.equal(composer.chips().length, 1);
  });
}

for (const [code, words, other] of [
  [
    'media-file-access',
    'a, b.zip: not sent. The model can open this type of file only with its read tool, which this session does not allow.',
    () => new File(['PK'], 'a, b.zip', { type: 'application/zip' }),
  ],
  [
    'media-pdf-unreadable',
    'Invalid PDF structure.',
    () => new File(['%PDF-1.4'], 'torn.pdf', { type: 'application/pdf' }),
  ],
]) {
  test(`a refusal with ${code} belongs to its own file, not to the audio beside it`, async (t) => {
    let sends = 0;
    const composer = await mount(t, `refused-beside-${code}`, async () => {
      sends += 1;
      throw Object.assign(new Error(words), { code });
    });
    const remove = (name) =>
      act(async () =>
        [...composer.host.querySelectorAll('.attachment-card')]
          .find((card) => card.textContent.includes(name))
          .querySelector('.attachment-card-remove')
          .click()
      );
    await composer.render('unknown');
    await composer.type('listen');
    await composer.attach(mp3());
    const file = other();
    await composer.attach(file);
    await toastOf(composer.send);
    await composer.settle(() => composer.chips().length === 2);
    assert.equal(composer.status(), '', 'nothing is held back');
    await toastOf(composer.send);
    await composer.settle(() => composer.chips().length === 2);
    assert.equal(sends, 2, 'the core is asked again: the session may allow it by now');
    const dismissed = [];
    const heard = (event) => dismissed.push(event.detail);
    window.addEventListener(DESKTOP_TOAST_DISMISS_EVENT, heard);
    t.after(() => window.removeEventListener(DESKTOP_TOAST_DISMISS_EVENT, heard));
    await remove('memo.mp3');
    assert.equal(dismissed.length, 0, 'the audio was not refused: the error stays');
    await composer.attach(mp3());
    await remove(file.name);
    assert.ok(dismissed.length > 0, 'the error is taken back');
    await composer.send();
    await composer.settle(() => sends === 3);
    assert.equal(sends, 3);
  });
}

test('a refused file is not sent again to the same model; another model or its removal ends the refusal', async (t) => {
  let sends = 0;
  let refuses = true;
  const composer = await mount(t, 'refused-held', async () => {
    sends += 1;
    if (refuses) throw Object.assign(new Error('memo.mp3: too long'), { code: 'media-too-long' });
    return true;
  });
  const button = () => composer.host.querySelector('.send-button');
  const refuse = async () => {
    await toastOf(composer.send);
    await composer.settle(() => composer.chips().length > 0);
  };
  await composer.render('unknown');
  await composer.type('listen');
  await composer.attach(mp3());
  assert.equal(button().disabled, false);
  await refuse();
  const reason = 'An attached audio or video file is too long for this model.';
  assert.equal(sends, 1);
  assert.equal(composer.status(), reason);
  assert.equal(button().disabled, true);
  await composer.send();
  assert.equal(sends, 1, 'the same file is not uploaded for the same answer');

  const dismissed = [];
  const heard = (event) => dismissed.push(event.detail);
  window.addEventListener(DESKTOP_TOAST_DISMISS_EVENT, heard);
  t.after(() => window.removeEventListener(DESKTOP_TOAST_DISMISS_EVENT, heard));
  await composer.render('hears');
  assert.equal(composer.status(), '');
  assert.ok(dismissed.length > 0, 'the error is taken back');
  assert.equal(button().disabled, false);

  await refuse();
  assert.equal(sends, 2);
  assert.equal(composer.status(), reason);
  await act(async () => composer.host.querySelector('.attachment-card-remove').click());
  assert.equal(composer.status(), '');
  assert.equal(button().disabled, false);
  refuses = false;
  await composer.send();
  await composer.settle(() => sends === 3);
  assert.equal(sends, 3);
});
