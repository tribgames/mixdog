import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: [
    'navigator',
    'Element',
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'HTMLButtonElement',
    'CompositionEvent',
    'InputEvent',
    'FileReader',
  ],
  actEnvironment: false,
});
globalThis.Blob = dom.window.Blob;
globalThis.File = dom.window.File;
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
dom.window.HTMLElement.prototype.attachEvent = () => {};
dom.window.HTMLElement.prototype.detachEvent = () => {};
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const { StudioComposer } = await import('./studio-composer.tsx');
const { studioSpendNotice } = await import('./studio-composer-notice.tsx');
const { studioRouteRows } = await import('./studio-pane-support.tsx');
const { SurfaceActiveContext } = await import('./surface-activity.ts');
const { createStudioGenerationActions, fileInputKind } = await import('./studio-pane-generation.ts');
const { StudioPane } = await import('./StudioView.tsx');
const { EMPTY_STUDIO_ATTACHMENTS } = await import('./studio-attachments.ts');
const { requestOptions } = await import('./studio-request-options.ts');
const { DEFAULT_STUDIO_OPTIONS } = await import('./studio-support.ts');

const nextTask = () => act(() => new Promise((resolve) => setTimeout(resolve, 0)));

const basePrice = { credits: null, cutout: false, pending: false, error: '' };
const baseRoom = { image: 5, video: 0, audio: 0 };

function mountStudioComposer(t, initialProps = {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  let latestProps = initialProps;
  let setPromptExternal;
  function Harness({ props }) {
    const [prompt, setPrompt] = useState(props.initialPrompt ?? '');
    const promptRef = useRef(null);
    const fileInput = useRef(null);
    setPromptExternal = setPrompt;
    return React.createElement(StudioComposer, {
      boardId: '',
      boards: [],
      dropping: false,
      fileInput,
      kind: 'image',
      lane: 'gemini',
      model: 'imagen',
      modelEntries: [],
      price: basePrice,
      prompt,
      promptRef,
      railTaken: false,
      references: [],
      clips: [],
      room: baseRoom,
      ways: null,
      routeRows: [],
      slider: null,
      onFiles: async () => {},
      onGenerate: () => {},
      onOpenReference: async () => {},
      onPromptChange: setPrompt,
      onSlotMove: () => {},
      onSlotRemove: () => {},
      onSelectBoard: () => {},
      onSelectModel: () => {},
      ...props,
    });
  }
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return {
    host,
    render: (nextProps = {}) => {
      latestProps = { ...latestProps, ...nextProps };
      return act(async () => root.render(React.createElement(Harness, { props: latestProps })));
    },
    textarea: () => host.querySelector('textarea'),
    sendButton: () => host.querySelector('button.send-button'),
    setPrompt: (value) => act(async () => setPromptExternal(value)),
  };
}

function setTextValue(element, value) {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
  setter.call(element, value);
  element.dispatchEvent(new window.Event('input', { bubbles: true }));
}

test('IME Enter (Windows Process/229) commits without a stray line break and the next Enter generates', async (t) => {
  let runs = 0;
  const view = mountStudioComposer(t, {
    onGenerate: () => {
      runs += 1;
    },
  });
  await view.render();
  const field = view.textarea();
  field.focus();

  await act(async () => field.dispatchEvent(new window.CompositionEvent('compositionstart', { bubbles: true })));
  await act(async () => setTextValue(field, '안녕'));
  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', {
        key: 'Process',
        code: 'Enter',
        keyCode: 229,
        bubbles: true,
        cancelable: true,
      })
    );
  });
  await act(async () =>
    field.dispatchEvent(new window.CompositionEvent('compositionend', { bubbles: true, data: '안녕' }))
  );
  const lineBreak = new window.InputEvent('beforeinput', {
    inputType: 'insertLineBreak',
    bubbles: true,
    cancelable: true,
  });
  await act(async () => field.dispatchEvent(lineBreak));
  assert.equal(lineBreak.defaultPrevented, true, 'no blank line follows the IME commit');
  assert.equal(runs, 0, 'committing the syllable does not start a run');
  await act(async () =>
    field.dispatchEvent(new window.KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', bubbles: true }))
  );

  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true, cancelable: true })
    );
  });
  assert.equal(runs, 1, 'the next Enter starts one run');
});

test('an IME line break that arrives after the Enter keyup is still dropped', async (t) => {
  let runs = 0;
  const view = mountStudioComposer(t, {
    onGenerate: () => {
      runs += 1;
    },
  });
  await view.render();
  const field = view.textarea();
  field.focus();

  await act(async () => field.dispatchEvent(new window.CompositionEvent('compositionstart', { bubbles: true })));
  await act(async () => setTextValue(field, '안녕'));
  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', {
        key: 'Process',
        code: 'Enter',
        keyCode: 229,
        bubbles: true,
        cancelable: true,
      })
    );
  });
  await act(async () =>
    field.dispatchEvent(new window.CompositionEvent('compositionend', { bubbles: true, data: '안녕' }))
  );
  await act(async () =>
    field.dispatchEvent(new window.KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', bubbles: true }))
  );
  const lineBreak = new window.InputEvent('beforeinput', {
    inputType: 'insertLineBreak',
    bubbles: true,
    cancelable: true,
  });
  await act(async () => field.dispatchEvent(lineBreak));
  assert.equal(lineBreak.defaultPrevented, true, 'no blank line follows the IME commit');
  assert.equal(runs, 0, 'committing the syllable does not start a run');

  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true, cancelable: true })
    );
  });
  assert.equal(runs, 1, 'the next Enter starts one run');
});

test('Chromium Process/229 -> compositionend -> Enter before keyup does not generate on the commit press', async (t) => {
  let runs = 0;
  const view = mountStudioComposer(t, {
    initialPrompt: '안녕',
    onGenerate: () => {
      runs += 1;
    },
  });
  await view.render();
  const field = view.textarea();
  field.focus();

  await act(async () => field.dispatchEvent(new window.CompositionEvent('compositionstart', { bubbles: true })));
  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', {
        key: 'Process',
        code: 'Enter',
        keyCode: 229,
        bubbles: true,
        cancelable: true,
      })
    );
  });
  await act(async () =>
    field.dispatchEvent(new window.CompositionEvent('compositionend', { bubbles: true, data: '안녕' }))
  );
  // Chromium can deliver a follow-up non-composing Enter keydown before keyup on the same physical press.
  const followUpEnter = new window.KeyboardEvent('keydown', {
    key: 'Enter',
    code: 'Enter',
    keyCode: 13,
    bubbles: true,
    cancelable: true,
  });
  await act(async () => field.dispatchEvent(followUpEnter));
  assert.equal(followUpEnter.defaultPrevented, true, 'follow-up Enter from the commit press is suppressed');
  assert.equal(runs, 0, 'the commit press must not also generate');

  const lineBreak = new window.InputEvent('beforeinput', {
    inputType: 'insertLineBreak',
    bubbles: true,
    cancelable: true,
  });
  await act(async () => field.dispatchEvent(lineBreak));
  assert.equal(lineBreak.defaultPrevented, true, 'stray line break after the commit press is still suppressed');

  await act(async () =>
    field.dispatchEvent(new window.KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', bubbles: true }))
  );
  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true, cancelable: true })
    );
  });
  assert.equal(runs, 1, 'a fresh Enter press after keyup generates once');
});

test('IME commit without a separate input event updates Studio prompt before the next Enter generates', async (t) => {
  const sent = [];
  let latestPrompt = '안';
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  function PromptCapture() {
    const [prompt, setPrompt] = useState('안');
    latestPrompt = prompt;
    const promptRef = useRef(null);
    const fileInput = useRef(null);
    return React.createElement(StudioComposer, {
      boardId: '',
      boards: [],
      dropping: false,
      fileInput,
      kind: 'image',
      lane: 'gemini',
      model: 'imagen',
      modelEntries: [],
      price: basePrice,
      prompt,
      promptRef,
      railTaken: false,
      references: [],
      clips: [],
      room: baseRoom,
      ways: null,
      routeRows: [],
      slider: null,
      onFiles: async () => {},
      onGenerate: () => sent.push(prompt),
      onOpenReference: async () => {},
      onPromptChange: setPrompt,
      onSlotMove: () => {},
      onSlotRemove: () => {},
      onSelectBoard: () => {},
      onSelectModel: () => {},
    });
  }
  await act(async () => root.render(React.createElement(PromptCapture)));
  const field = host.querySelector('textarea');
  field.focus();

  await act(async () => field.dispatchEvent(new window.CompositionEvent('compositionstart', { bubbles: true })));
  // Simulate an IME committing directly to element.value without firing a separate input event.
  const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
  setter.call(field, '안녕');
  await act(async () =>
    field.dispatchEvent(new window.CompositionEvent('compositionend', { bubbles: true, data: '안녕' }))
  );
  assert.equal(latestPrompt, '안녕', 'compositionend pushes the committed text into Studio prompt state');

  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true, cancelable: true })
    );
  });
  assert.deepEqual(sent, ['안녕'], 'the next Enter sends the committed text, not the pre-commit draft');
});

test('Shift+Enter while composing adds one line break after compositionend', async (t) => {
  let runs = 0;
  const view = mountStudioComposer(t, {
    onGenerate: () => {
      runs += 1;
    },
  });
  await view.render();
  const field = view.textarea();
  field.focus();

  await act(async () => field.dispatchEvent(new window.CompositionEvent('compositionstart', { bubbles: true })));
  await act(async () => setTextValue(field, '안녕하세요'));
  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', {
        key: 'Process',
        code: 'Enter',
        keyCode: 229,
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      })
    );
  });
  await nextTask();
  assert.equal(field.value, '안녕하세요');
  await act(async () =>
    field.dispatchEvent(new window.CompositionEvent('compositionend', { bubbles: true, data: '요' }))
  );
  const lineBreak = new window.InputEvent('beforeinput', {
    inputType: 'insertLineBreak',
    bubbles: true,
    cancelable: true,
  });
  await act(async () => field.dispatchEvent(lineBreak));
  await act(async () =>
    field.dispatchEvent(new window.KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', bubbles: true }))
  );
  await nextTask();
  assert.equal(lineBreak.defaultPrevented, true);
  assert.equal(field.value, '안녕하세요\n');
  assert.equal(runs, 0);
});

test('holding Enter and pressing again while startMediaJob is pending queue only one run and show starting state immediately', async (t) => {
  let resolveJob;
  const startedCalls = [];
  const jobs = [];
  const setJobs = (updater) => {
    const next = typeof updater === 'function' ? updater(jobs) : updater;
    jobs.splice(0, jobs.length, ...next);
  };
  const api = {
    invokeCapability: ({ capability, args }) => {
      if (capability !== 'startMediaJob') return Promise.resolve({ value: undefined });
      startedCalls.push(args[0]);
      return new Promise((resolve) => {
        resolveJob = (value) => resolve({ value });
      });
    },
  };
  const lane = {
    id: 'gemini',
    label: 'Gemini',
    authType: 'api',
    authProvider: 'google',
    authenticated: true,
    kinds: ['image'],
    image: null,
    video: null,
  };
  const actions = createStudioGenerationActions({
    activeModel: 'imagen',
    api,
    attachments: EMPTY_STUDIO_ATTACHMENTS,
    boardId: '',
    captureVideoPoster: async () => ({ url: '', duration: 0 }),
    controls: {},
    kind: 'image',
    lane,
    options: DEFAULT_STUDIO_OPTIONS,
    prompt: 'A brass compass',
    setAttachments: () => {},
    setError: () => {},
    setJobs,
    setOptions: () => {},
    showNotice: () => {},
  });

  // Exact StudioView wiring: `onGenerate={() => void generate()}` swallows the return value.
  const view = mountStudioComposer(t, {
    initialPrompt: 'A brass compass',
    onGenerate: () => void actions.generate(),
  });
  await view.render();
  const field = view.textarea();

  // Key repeat from holding Enter must never start a run.
  const repeated = new window.KeyboardEvent('keydown', {
    key: 'Enter',
    code: 'Enter',
    repeat: true,
    bubbles: true,
    cancelable: true,
  });
  await act(async () => field.dispatchEvent(repeated));
  assert.equal(repeated.defaultPrevented, true);
  assert.equal(startedCalls.length, 0);

  // First real Enter press starts one run and immediately flips the composer button to starting.
  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true })
    );
  });
  assert.equal(startedCalls.length, 1);
  assert.equal(view.sendButton().disabled, true, 'send button disables while startMediaJob has not answered');
  assert.equal(view.sendButton().getAttribute('aria-busy'), 'true');
  assert.equal(view.sendButton().getAttribute('aria-label'), 'Starting generation');

  // A second Enter press, button click, or direct generate() call before startMediaJob answers must not queue a duplicate.
  await act(async () => {
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true })
    );
    view.sendButton().click();
    await actions.generate();
  });
  assert.equal(startedCalls.length, 1, 'slow runtime reply never causes a duplicate startMediaJob');

  // Once startMediaJob answers, the composer re-enables so the next press can queue another run behind the tile.
  await act(async () => {
    resolveJob({
      id: 'job-1',
      kind: 'image',
      lane: 'gemini',
      model: 'imagen',
      status: 'queued',
      startedAt: Date.now(),
    });
    await Promise.resolve();
  });
  assert.equal(jobs.length, 1);
  assert.equal(view.sendButton().disabled, false);
  assert.equal(view.sendButton().getAttribute('aria-busy'), null);
  assert.equal(view.sendButton().getAttribute('aria-label'), 'Generate');

  await act(async () => {
    view.sendButton().click();
  });
  assert.equal(startedCalls.length, 2, 'after the first job lands, another press queues a second run');
  await act(async () => {
    resolveJob({
      id: 'job-2',
      kind: 'image',
      lane: 'gemini',
      model: 'imagen',
      status: 'queued',
      startedAt: Date.now(),
    });
    await Promise.resolve();
  });
});

test('a blocked Generate says why on the card edge, and Enter shows the reason it was waiting on', async (t) => {
  let runs = 0;
  const view = mountStudioComposer(t, {
    block: { tone: 'warning', text: 'Add the first frame to generate.' },
    onGenerate: () => {
      runs += 1;
    },
  });
  await view.render();
  const notice = () => view.host.querySelector('.studio-notice')?.textContent ?? '';
  assert.equal(notice(), 'Add the first frame to generate.');
  assert.equal(view.sendButton().disabled, true);
  assert.equal(view.sendButton().getAttribute('aria-label'), 'Generate · Add the first frame to generate.');

  // An empty prompt is said only when a press asks for it.
  await view.render({ block: null });
  assert.equal(notice(), '');
  const enter = () =>
    act(async () => {
      const field = view.textarea();
      field.focus();
      field.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true })
      );
    });
  await enter();
  assert.equal(notice(), 'Enter a prompt.');
  assert.equal(runs, 0);
  await view.setPrompt('A lighthouse');
  assert.equal(notice(), '', 'the reason leaves once it no longer holds');
  await enter();
  assert.equal(runs, 1);
});

test('an error on the card edge closes with ×, and its action says what it does', async (t) => {
  let dismissed = 0;
  let reloads = 0;
  const view = mountStudioComposer(t, {
    initialPrompt: 'A lighthouse',
    error: {
      tone: 'danger',
      text: 'Model catalog unavailable.',
      action: { label: 'Reload models', onPress: () => (reloads += 1) },
      onDismiss: () => (dismissed += 1),
    },
  });
  await view.render();
  const line = view.host.querySelector('.studio-notice');
  assert.equal(line.getAttribute('role'), 'alert');
  assert.equal(view.sendButton().disabled, false, 'an error does not block the next run');
  await act(async () => [...line.querySelectorAll('button')].find((b) => b.textContent === 'Reload models').click());
  await act(async () => line.querySelector('[aria-label="Dismiss error"]').click());
  assert.deepEqual([reloads, dismissed], [1, 1]);
});

test('the model button opens the catalog itself, and a range duration rides its own chip', async (t) => {
  const picked = [];
  const view = mountStudioComposer(t, {
    kind: 'video',
    lane: 'xai',
    model: 'grok-video',
    modelEntries: [
      { lane: 'xai', laneLabel: 'xAI', model: 'grok-video', label: 'Grok Video' },
      { lane: 'xai', laneLabel: 'xAI', model: 'grok-video-2', label: 'Grok Video 2' },
    ],
    slider: { label: 'Duration', min: 1, max: 15, value: 6, onChange: () => {} },
    onSelectModel: (entry) => picked.push(entry.model),
  });
  await view.render();
  await act(async () => view.host.querySelector('.studio-model-trigger').click());
  assert.equal(document.querySelectorAll('.route-sheet-row').length, 0, 'no settings list stands in between');
  const option = [...document.querySelectorAll('.model-option-row')].find((row) =>
    row.textContent.includes('Grok Video 2')
  );
  await act(async () => option.click());
  assert.equal(document.activeElement, view.host.querySelector('.studio-model-trigger'), 'a pick returns focus');
  assert.deepEqual(picked, ['grok-video-2']);

  const chip = view.host.querySelector('.studio-composer-controls [aria-label="Duration"]');
  assert.equal(chip.textContent, '6s');
  await act(async () => chip.click());
  const range = document.querySelector('.studio-duration-popover input[type="range"]');
  assert.deepEqual(
    [range.getAttribute('aria-label'), range.min, range.max, range.value, range.getAttribute('aria-valuetext')],
    ['Duration', '1', '15', '6', '6s']
  );
  await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  assert.equal(document.querySelector('.studio-duration-popover'), null);
});

test('a Dreamina price over the per-run limit or the credits left blocks before the run is queued', () => {
  let opened = 0;
  const openLimit = () => (opened += 1);
  const overLimit = studioSpendNotice(240, 100, 5000, openLimit);
  assert.equal(overLimit.text, 'Over the 100-credit limit.');
  overLimit.action.onPress();
  assert.equal(opened, 1, 'Change limit opens the setting');
  assert.equal(studioSpendNotice(80, 100, '50', openLimit).text, 'Exceeds your 50 credits left.');
  assert.equal(studioSpendNotice(80, 100, 500, openLimit), null);
  assert.equal(studioSpendNotice(null, 100, 0, openLimit), null, 'a price not known yet blocks nothing');
});

test('a price that could not be checked opens its reason by press and checks again', async (t) => {
  let rechecks = 0;
  const view = mountStudioComposer(t, {
    price: { ...basePrice, error: 'Dreamina did not answer.', recheck: () => (rechecks += 1) },
  });
  await view.render();
  const why = view.host.querySelector('button.studio-price');
  assert.equal(why.getAttribute('aria-label'), "Couldn't check cost");
  await act(async () => why.click());
  const popover = document.querySelector('.studio-price-popover');
  assert.match(popover.textContent, /Couldn't check cost/);
  assert.doesNotMatch(popover.textContent, /Dreamina did not answer\./);
  await act(async () => popover.querySelector('[aria-expanded]').click());
  assert.match(popover.querySelector('pre').textContent, /Dreamina did not answer\./);
  await act(async () => [...popover.querySelectorAll('button')].find((b) => b.textContent === 'Check again').click());
  assert.equal(rechecks, 1);
});

test('a stand-in model’s chips show the values a run sends, and the remembered ones stay', () => {
  const controls = {
    aspectRatio: ['16:9', '9:16'],
    resolution: ['720p', '1080p'],
    quality: ['low', 'high'],
    audio: ['on', 'off'],
    search: ['off', 'web'],
    voices: [{ id: 'ava', label: 'Ava' }],
    maxVoices: 1,
    voiceRequired: true,
  };
  const options = {
    ...DEFAULT_STUDIO_OPTIONS,
    aspectRatio: '21:9',
    resolution: '4k',
    quality: 'medium',
    audio: 'maybe',
    search: 'image',
    voice: '',
  };
  let writes = 0;
  const { routeRows } = studioRouteRows({
    controls,
    disabled: false,
    kind: 'video',
    way: '',
    options,
    setOptions: () => (writes += 1),
  });
  const sent = requestOptions(controls, 'video', options);
  const shown = Object.fromEntries(routeRows.map((row) => [row.id, row.value]));
  assert.deepEqual(
    [shown.aspectRatio, shown.resolution, shown.quality, shown.audio, shown.voice],
    [sent.aspectRatio, sent.resolution, sent.quality, sent.audio, sent.voices[0]]
  );
  assert.equal(sent.search, undefined, 'an unlisted search is not sent');
  assert.equal(routeRows.find((row) => row.id === 'search').valueLabel, 'Off');
  assert.equal(routeRows.find((row) => row.id === 'voice').valueLabel, 'Ava');
  assert.equal(writes, 0, 'showing them writes nothing back');
  assert.equal(options.aspectRatio, '21:9');
});

test('a stand-in model that makes no GIF shows no Frames chip, and the remembered frames stay', () => {
  const options = { ...DEFAULT_STUDIO_OPTIONS, format: 'gif', frames: 9 };
  const frames = (controls) =>
    studioRouteRows({
      controls,
      disabled: false,
      kind: 'image',
      way: '',
      options,
      setOptions: () => {},
    }).routeRows.find((row) => row.id === 'frames');
  assert.equal(frames({ aspectRatio: ['16:9'] }), undefined);
  assert.equal(frames({ format: ['png', 'gif'], frameRange: [2, 12] })?.value, '9');
  assert.equal(options.frames, 9);
});

test('a reason shown on a press lasts until it changes or an error arrives', async (t) => {
  const view = mountStudioComposer(t);
  await view.render();
  const notice = () => view.host.querySelector('.studio-notice')?.textContent ?? '';
  const enter = () =>
    act(async () => {
      const field = view.textarea();
      field.focus();
      field.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true })
      );
    });
  await enter();
  assert.equal(notice(), 'Enter a prompt.');
  const error = { tone: 'danger', text: 'Moving the work failed.', onDismiss: () => {} };
  await view.render({ error });
  assert.equal(notice(), 'Moving the work failed.', 'a later error is not hidden by the asked reason');
  await view.render({ error: null });
  assert.equal(notice(), '', 'the asked reason does not come back with the error gone');
  await view.setPrompt('A lighthouse');
  await view.setPrompt('');
  assert.equal(notice(), '', 'an emptied prompt waits for the next press');
});

test('an error on the card edge stays in view through a press that cannot run', async (t) => {
  const error = { tone: 'danger', text: 'Moving the work failed.', onDismiss: () => {} };
  const view = mountStudioComposer(t, { error });
  await view.render();
  await act(async () => {
    const field = view.textarea();
    field.focus();
    field.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true })
    );
  });
  assert.equal(view.host.querySelector('.studio-notice')?.textContent, 'Moving the work failed.');
  await view.render({ error: { ...error, details: 'The board is gone.' } });
  assert.equal(view.host.querySelector('.studio-notice-text')?.title, 'The board is gone.', 'a later one too');
});

test('checking a price again keeps the keyboard focus, and hands it back to a "?" that returns', async (t) => {
  const failed = { ...basePrice, error: 'Dreamina did not answer.', recheck: () => {} };
  const view = mountStudioComposer(t, { price: failed });
  await view.render();
  await act(async () => view.host.querySelector('button.studio-price').click());
  const again = [...document.querySelectorAll('.studio-price-popover button')].find(
    (b) => b.textContent === 'Check again'
  );
  await act(async () => again.click());
  await view.render({ price: { ...basePrice, pending: true } });
  assert.equal(document.activeElement, view.host.querySelector('.studio-price-slot'), 'focus waits on the price');
  await view.render({ price: failed });
  assert.equal(document.activeElement, view.host.querySelector('button.studio-price'));
});

test('a parked surface takes the open model catalog and duration slider away', async (t) => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  function Parked({ active }) {
    const promptRef = useRef(null);
    const fileInput = useRef(null);
    return React.createElement(
      SurfaceActiveContext.Provider,
      { value: active },
      React.createElement(StudioComposer, {
        boardId: '',
        boards: [],
        dropping: false,
        fileInput,
        kind: 'video',
        lane: 'xai',
        model: 'grok-video',
        modelEntries: [{ lane: 'xai', laneLabel: 'xAI', model: 'grok-video', label: 'Grok Video' }],
        price: basePrice,
        prompt: '',
        promptRef,
        railTaken: false,
        references: [],
        clips: [],
        room: baseRoom,
        ways: null,
        routeRows: [],
        slider: { label: 'Duration', min: 1, max: 15, value: 6, onChange: () => {} },
        onFiles: async () => {},
        onGenerate: () => {},
        onOpenReference: async () => {},
        onPromptChange: () => {},
        onSlotMove: () => {},
        onSlotRemove: () => {},
        onSelectBoard: () => {},
        onSelectModel: () => {},
      })
    );
  }
  await act(async () => root.render(React.createElement(Parked, { active: true })));
  await act(async () => host.querySelector('.studio-model-trigger').click());
  assert.ok(document.querySelector('.model-catalog-panel'));
  await act(async () => root.render(React.createElement(Parked, { active: false })));
  assert.equal(document.querySelector('.model-catalog-panel'), null);
  await act(async () => root.render(React.createElement(Parked, { active: true })));
  await act(async () => host.querySelector('[aria-label="Duration"]').click());
  assert.ok(document.querySelector('.studio-duration-popover'));
  await act(async () => root.render(React.createElement(Parked, { active: false })));
  assert.equal(document.querySelector('.studio-duration-popover'), null);
});

test('parking the Studio pane takes its open model catalog away', async (t) => {
  const lane = {
    id: 'gemini',
    label: 'Gemini',
    authType: 'api',
    authProvider: 'google',
    authenticated: true,
    kinds: ['image'],
    image: { models: [{ id: 'image-model', label: 'Image model' }], defaultModel: 'image-model', controls: {} },
    video: null,
  };
  const api = {
    invokeCapability: async ({ capability }) => {
      if (capability === 'listMediaLanes') return { value: [lane] };
      if (capability === 'listMediaAssets') return { value: { assets: [], total: 0 } };
      if (capability === 'listMediaBoards') return { value: { boards: [] } };
      return { value: undefined };
    },
  };
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => {
    root.render(React.createElement(StudioPane, { api, active: true }));
    await new Promise((resolve) => setTimeout(resolve, 25));
  });
  await act(async () => host.querySelector('.studio-model-trigger').click());
  assert.ok(document.querySelector('.model-catalog-panel'));
  await act(async () => root.render(React.createElement(StudioPane, { api, active: false })));
  assert.equal(document.querySelector('.model-catalog-panel'), null);
});

test('on a phone the model sheet opens at rest, without focusing its search', async (t) => {
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  t.after(() => document.documentElement.removeAttribute('data-mixdog-mobile-tabs'));
  const view = mountStudioComposer(t, {
    modelEntries: [{ lane: 'gemini', laneLabel: 'Gemini', model: 'imagen', label: 'Imagen' }],
  });
  await view.render();
  await act(async () => view.host.querySelector('.studio-model-trigger').click());
  const sheet = document.querySelector('.model-catalog-panel');
  assert.equal(sheet.getAttribute('data-phone-sheet'), 'tall');
  assert.notEqual(document.activeElement, sheet.querySelector('input'), 'no keyboard rises on open');
  assert.equal(sheet.hasAttribute('data-sheet-expanded'), false);
});

test('on a phone surface, Enter keeps a line break and the send button generates', async (t) => {
  const originalDesktop = window.mixdogDesktop;
  const originalUA = Object.getOwnPropertyDescriptor(window.navigator, 'userAgent');
  const originalTouch = Object.getOwnPropertyDescriptor(window.navigator, 'maxTouchPoints');
  const originalWidth = Object.getOwnPropertyDescriptor(window, 'innerWidth');
  window.mixdogDesktop = { remoteMode: true };
  Object.defineProperty(window.navigator, 'userAgent', {
    configurable: true,
    value: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15',
  });
  Object.defineProperty(window.navigator, 'maxTouchPoints', { configurable: true, value: 5 });
  Object.defineProperty(window, 'innerWidth', { configurable: true, value: 390 });
  t.after(() => {
    window.mixdogDesktop = originalDesktop;
    if (originalUA) Object.defineProperty(window.navigator, 'userAgent', originalUA);
    else delete window.navigator.userAgent;
    if (originalTouch) Object.defineProperty(window.navigator, 'maxTouchPoints', originalTouch);
    else delete window.navigator.maxTouchPoints;
    if (originalWidth) Object.defineProperty(window, 'innerWidth', originalWidth);
    else delete window.innerWidth;
  });

  let runs = 0;
  const view = mountStudioComposer(t, {
    initialPrompt: 'Ocean wave',
    onGenerate: () => {
      runs += 1;
    },
  });
  await view.render();
  const field = view.textarea();
  field.focus();

  const enter = new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true });
  await act(async () => field.dispatchEvent(enter));
  assert.equal(enter.defaultPrevented, false, 'Enter leaves the native line break on phone');
  assert.equal(runs, 0, 'Enter does not submit on phone');

  await act(async () => view.sendButton().click());
  assert.equal(runs, 1, 'send button submits on phone');
});

function remoteWideSurface(t, userAgent, maxTouchPoints) {
  const originalDesktop = window.mixdogDesktop;
  const originalUA = Object.getOwnPropertyDescriptor(window.navigator, 'userAgent');
  const originalTouch = Object.getOwnPropertyDescriptor(window.navigator, 'maxTouchPoints');
  const originalWidth = Object.getOwnPropertyDescriptor(window, 'innerWidth');
  window.mixdogDesktop = { remoteMode: true };
  Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: userAgent });
  Object.defineProperty(window.navigator, 'maxTouchPoints', { configurable: true, value: maxTouchPoints });
  Object.defineProperty(window, 'innerWidth', { configurable: true, value: 1200 });
  t.after(() => {
    window.mixdogDesktop = originalDesktop;
    if (originalUA) Object.defineProperty(window.navigator, 'userAgent', originalUA);
    else delete window.navigator.userAgent;
    if (originalTouch) Object.defineProperty(window.navigator, 'maxTouchPoints', originalTouch);
    else delete window.navigator.maxTouchPoints;
    if (originalWidth) Object.defineProperty(window, 'innerWidth', originalWidth);
    else delete window.innerWidth;
  });
}

async function pressStudioEnter(t) {
  let runs = 0;
  const view = mountStudioComposer(t, {
    initialPrompt: 'Ocean wave',
    onGenerate: () => {
      runs += 1;
    },
  });
  await view.render();
  const field = view.textarea();
  field.focus();
  const enter = new window.KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true });
  await act(async () => field.dispatchEvent(enter));
  return { prevented: enter.defaultPrevented, runs };
}

test('on a wide unfolded/tablet touch surface, Enter keeps a line break instead of generating', async (t) => {
  remoteWideSurface(t, 'Mozilla/5.0 (Linux; Android 14; SM-X910) AppleWebKit/537.36 Chrome/126.0', 5);
  const { prevented, runs } = await pressStudioEnter(t);
  assert.equal(prevented, false, 'Enter leaves the native line break on a wide touch screen');
  assert.equal(runs, 0, 'Enter does not generate on a wide touch screen');
});

test('on a wide desktop surface with a physical keyboard, Enter still generates', async (t) => {
  remoteWideSurface(t, 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/126.0', 0);
  const { prevented, runs } = await pressStudioEnter(t);
  assert.equal(prevented, true);
  assert.equal(runs, 1);
});

test('opening Studio on a coarse-pointer touch device does not auto-focus the prompt textarea', async (t) => {
  const originalMatchMedia = window.matchMedia;
  const setCoarse = (coarse) => {
    window.matchMedia = (query) => ({
      matches: query === '(pointer: coarse)' ? coarse : false,
      media: query,
      addEventListener() {},
      removeEventListener() {},
    });
  };
  t.after(() => {
    window.matchMedia = originalMatchMedia;
  });

  const api = {
    invokeCapability: async ({ capability }) => {
      if (capability === 'listMediaLanes') return { value: { lanes: [] } };
      if (capability === 'listMediaAssets') return { value: { assets: [], total: 0 } };
      if (capability === 'listMediaBoards') return { value: { boards: [] } };
      return { value: undefined };
    },
  };

  const mountPane = async (coarse) => {
    setCoarse(coarse);
    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);
    await act(async () => root.render(React.createElement(StudioPane, { api, active: true })));
    const prompt = host.querySelector('.studio-composer textarea');
    const focused = document.activeElement === prompt;
    await act(async () => root.unmount());
    host.remove();
    return { hasPrompt: Boolean(prompt), focused };
  };

  const touchResult = await mountPane(true);
  assert.equal(touchResult.hasPrompt, true);
  assert.equal(touchResult.focused, false, 'coarse pointer stands down so the soft keyboard stays closed');

  const desktopResult = await mountPane(false);
  assert.equal(desktopResult.hasPrompt, true);
  assert.equal(desktopResult.focused, true, 'desktop still focuses the prompt when opening Studio');
});

test('pasting video and audio files attaches them only when the current kind/model takes them', async (t) => {
  const received = [];
  const view = mountStudioComposer(t, {
    kind: 'video',
    room: { image: 1, video: 1, audio: 1 },
    onFiles: async (files) => {
      received.push(...files);
    },
  });
  await view.render();

  const paste = async (files) => {
    const event = new window.Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', {
      value: { files, items: [], getData: () => '' },
    });
    await act(async () => view.textarea().dispatchEvent(event));
    return event;
  };

  const mp4 = new File(['vid'], 'clip.mp4', { type: 'video/mp4' });
  const mp3 = new File(['aud'], 'track.mp3', { type: 'audio/mpeg' });
  const png = new File(['img'], 'frame.png', { type: 'image/png' });

  // Video model taking video + audio attaches both.
  const vidEvent = await paste([mp4, mp3]);
  assert.equal(vidEvent.defaultPrevented, true);
  assert.deepEqual(
    received.map((file) => file.name),
    ['clip.mp4', 'track.mp3']
  );

  // Multi-way video model currently on frames still forwards pasted video/audio to onFiles so addFiles can switch ways.
  received.length = 0;
  await view.render({
    kind: 'video',
    room: { image: 2, video: 0, audio: 0 },
    ways: {
      ways: [
        { id: 'first_last_frame', label: 'Frames' },
        { id: 'm2v', label: 'References' },
      ],
      way: 'first_last_frame',
      rework: false,
      minReferences: 0,
      required: false,
      onPick: () => {},
    },
  });
  await paste([mp4]);
  assert.deepEqual(
    received.map((file) => file.name),
    ['clip.mp4']
  );

  // Image kind ignores pasted video and audio while still accepting images.
  received.length = 0;
  await view.render({ kind: 'image', room: { image: 5, video: 0, audio: 0 }, ways: null });
  const ignoredOnImage = await paste([mp4, mp3]);
  assert.equal(ignoredOnImage.defaultPrevented, false);
  assert.equal(received.length, 0);
  await paste([png]);
  assert.deepEqual(
    received.map((file) => file.name),
    ['frame.png']
  );

  // Audio kind taking audio attaches audio and ignores video/image.
  received.length = 0;
  await view.render({ kind: 'audio', room: { image: 0, video: 0, audio: 1 }, ways: null });
  await paste([mp4, png, mp3]);
  assert.deepEqual(
    received.map((file) => file.name),
    ['track.mp3']
  );
});

test('rich paste carrying both text/plain and an image keeps the text instead of attaching the image', async (t) => {
  const received = [];
  const view = mountStudioComposer(t, {
    kind: 'image',
    room: { image: 5, video: 0, audio: 0 },
    onFiles: async (files) => {
      received.push(...files);
    },
  });
  await view.render();

  const png = new File(['img'], 'word-copy.png', { type: 'image/png' });
  const richPaste = new window.Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(richPaste, 'clipboardData', {
    value: {
      files: [png],
      items: [],
      getData: (type) => (type === 'text/plain' ? 'Quarterly summary from Excel' : ''),
    },
  });
  await act(async () => view.textarea().dispatchEvent(richPaste));
  assert.equal(richPaste.defaultPrevented, false, 'rich paste with text/plain lets the browser paste the text');
  assert.equal(received.length, 0, 'rendered image beside rich text is not attached');
});

test('a video or sound file pasted with its name as text still attaches', async (t) => {
  const received = [];
  const view = mountStudioComposer(t, {
    kind: 'video',
    room: { image: 2, video: 1, audio: 1 },
    onFiles: async (files) => {
      received.push(...files);
    },
  });
  await view.render();
  const mp4 = new File(['vid'], 'take.mp4', { type: 'video/mp4' });
  const finderPaste = new window.Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(finderPaste, 'clipboardData', {
    value: { files: [mp4], items: [], getData: (type) => (type === 'text/plain' ? 'take.mp4' : '') },
  });
  await act(async () => view.textarea().dispatchEvent(finderPaste));
  assert.equal(finderPaste.defaultPrevented, true);
  assert.deepEqual(
    received.map((file) => file.name),
    ['take.mp4']
  );
});

test('pasted and picked files with empty MIME type classify by extension (e.g. clip.m4a)', async (t) => {
  const m4a = new File(['aud-bytes'], 'clip.m4a', { type: '' });
  assert.equal(fileInputKind(m4a), 'audio', 'empty MIME falls back to extension classification');
  assert.equal(fileInputKind(new File(['aud'], 'voice.aac', { type: '' })), 'audio');
  assert.equal(
    fileInputKind(new File(['vid'], 'take.mp4', { type: 'application/octet-stream' })),
    'video',
    'a generic type is read from the extension too'
  );

  const pasted = [];
  const view = mountStudioComposer(t, {
    kind: 'audio',
    room: { image: 0, video: 0, audio: 1 },
    onFiles: async (files) => {
      pasted.push(...files);
    },
  });
  await view.render();
  const pasteEvent = new window.Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(pasteEvent, 'clipboardData', {
    value: { files: [m4a], items: [], getData: () => '' },
  });
  await act(async () => view.textarea().dispatchEvent(pasteEvent));
  assert.equal(pasteEvent.defaultPrevented, true);
  assert.deepEqual(
    pasted.map((file) => file.name),
    ['clip.m4a']
  );

  // Picked through createStudioGenerationActions.addFiles, clip.m4a attaches with its resolved MIME type.
  const originalAudio = globalThis.Audio;
  globalThis.Audio = class {
    preload = '';
    duration = 4;
    onloadedmetadata = null;
    onerror = null;
    removeAttribute() {}
    load() {}
    set src(_value) {
      queueMicrotask(() => this.onloadedmetadata?.());
    }
  };
  t.after(() => {
    globalThis.Audio = originalAudio;
  });
  let attachments = EMPTY_STUDIO_ATTACHMENTS;
  const actions = createStudioGenerationActions({
    activeModel: 'tts-1',
    api: undefined,
    attachments,
    boardId: '',
    captureVideoPoster: async () => ({ url: '', duration: 0 }),
    controls: { maxAudioReferences: 1 },
    kind: 'audio',
    lane: null,
    options: DEFAULT_STUDIO_OPTIONS,
    prompt: '',
    setAttachments: (updater) => {
      attachments = typeof updater === 'function' ? updater(attachments) : updater;
    },
    setError: () => {},
    setJobs: () => {},
    setOptions: () => {},
    showNotice: () => {},
  });
  await actions.addFiles([m4a]);
  assert.equal(attachments.audios.length, 1);
  assert.equal(attachments.audios[0].name, 'clip.m4a');
  assert.equal(attachments.audios[0].mime, 'audio/mp4');
});

test('opening Studio on an Android phone reporting a fine pointer still suppresses prompt autofocus', async (t) => {
  const originalDesktop = window.mixdogDesktop;
  const originalUA = Object.getOwnPropertyDescriptor(window.navigator, 'userAgent');
  const originalTouch = Object.getOwnPropertyDescriptor(window.navigator, 'maxTouchPoints');
  const originalWidth = Object.getOwnPropertyDescriptor(window, 'innerWidth');
  const originalMatchMedia = window.matchMedia;
  window.mixdogDesktop = { remoteMode: true };
  Object.defineProperty(window.navigator, 'userAgent', {
    configurable: true,
    value:
      'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Mobile Safari/537.36',
  });
  Object.defineProperty(window.navigator, 'maxTouchPoints', { configurable: true, value: 5 });
  Object.defineProperty(window, 'innerWidth', { configurable: true, value: 412 });
  // Simulate an Android phone reporting a fine primary pointer (matchMedia('(pointer: coarse)') === false).
  window.matchMedia = (query) => ({
    matches: false,
    media: query,
    addEventListener() {},
    removeEventListener() {},
  });
  t.after(() => {
    window.mixdogDesktop = originalDesktop;
    if (originalUA) Object.defineProperty(window.navigator, 'userAgent', originalUA);
    else delete window.navigator.userAgent;
    if (originalTouch) Object.defineProperty(window.navigator, 'maxTouchPoints', originalTouch);
    else delete window.navigator.maxTouchPoints;
    if (originalWidth) Object.defineProperty(window, 'innerWidth', originalWidth);
    else delete window.innerWidth;
    window.matchMedia = originalMatchMedia;
  });

  const api = {
    invokeCapability: async ({ capability }) => {
      if (capability === 'listMediaLanes') return { value: { lanes: [] } };
      if (capability === 'listMediaAssets') return { value: { assets: [], total: 0 } };
      if (capability === 'listMediaBoards') return { value: { boards: [] } };
      return { value: undefined };
    },
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => root.render(React.createElement(StudioPane, { api, active: true })));
  const prompt = host.querySelector('.studio-composer textarea');
  assert.ok(prompt);
  assert.notEqual(
    document.activeElement,
    prompt,
    'Android phone classification suppresses autofocus even with a fine pointer'
  );
});

test('overflowing prompt marks top/bottom fade edges for touch browsers that hide scrollbars at rest', async (t) => {
  const view = mountStudioComposer(t, { initialPrompt: 'Short prompt' });
  await view.render();
  const field = view.textarea();

  let scrollHeight = 42;
  let clientHeight = 42;
  let scrollTop = 0;
  Object.defineProperties(field, {
    scrollHeight: { configurable: true, get: () => scrollHeight },
    clientHeight: { configurable: true, get: () => clientHeight },
    scrollTop: {
      configurable: true,
      get: () => scrollTop,
      set: (value) => {
        scrollTop = value;
      },
    },
  });

  await view.setPrompt('Short prompt');
  assert.equal(field.getAttribute('data-overflow-top'), null);
  assert.equal(field.getAttribute('data-overflow-bottom'), null);

  // Long prompt overflows past the 5-line cap at rest (scrollTop = 0): bottom edge cue shows.
  scrollHeight = 280;
  clientHeight = 120;
  scrollTop = 0;
  await view.setPrompt(Array(10).fill('Long prompt line').join('\n'));
  assert.equal(field.getAttribute('data-overflow-top'), null);
  assert.equal(field.getAttribute('data-overflow-bottom'), 'true');

  // Scrolled into the middle: both top and bottom edge cues show.
  scrollTop = 80;
  await act(async () => field.dispatchEvent(new window.Event('scroll')));
  assert.equal(field.getAttribute('data-overflow-top'), 'true');
  assert.equal(field.getAttribute('data-overflow-bottom'), 'true');

  // Scrolled to the bottom: only the top edge cue shows.
  scrollTop = 160;
  await act(async () => field.dispatchEvent(new window.Event('scroll')));
  assert.equal(field.getAttribute('data-overflow-top'), 'true');
  assert.equal(field.getAttribute('data-overflow-bottom'), null);
});

test('Studio Generate is blocked when signed-in lanes exist but no model is chosen yet', async (t) => {
  const started = [];
  const lanes = [
    {
      id: 'grok-oauth',
      label: 'Grok Imagine',
      authType: 'oauth',
      authProvider: 'grok-oauth',
      authenticated: true,
      kinds: ['image'],
      supportedKinds: ['image'],
      image: {
        defaultModel: 'grok-imagine-image',
        controls: {},
        models: [{ id: 'grok-imagine-image', label: 'Grok Imagine Image', controls: {} }],
      },
      video: null,
    },
    {
      id: 'openai-oauth',
      label: 'OpenAI Images',
      authType: 'oauth',
      authProvider: 'openai-oauth',
      authenticated: true,
      kinds: ['image'],
      supportedKinds: ['image'],
      image: {
        defaultModel: 'gpt-image-2',
        controls: {},
        models: [{ id: 'gpt-image-2', label: 'GPT Image 2', controls: {} }],
      },
      video: null,
    },
  ];
  const api = {
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability === 'listMediaLanes') return { value: lanes };
      if (capability === 'getMediaDefault') return { value: null };
      if (capability === 'listMediaAssets') return { value: { assets: [], total: 0 } };
      if (capability === 'listMediaBoards') return { value: { boards: [], total: 0 } };
      if (capability === 'listMediaJobs') return { value: [] };
      if (capability === 'startMediaJob') {
        started.push(args[0]);
        return { value: { id: 'job-unexpected', status: 'running' } };
      }
      return { value: undefined };
    },
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });

  await act(async () => root.render(React.createElement(StudioPane, { api, active: true })));
  await nextTask();

  const prompt = host.querySelector('.studio-composer textarea');
  const send = host.querySelector('.studio-composer button.send-button');
  assert.ok(prompt && send, 'composer prompt and Generate button render');
  assert.ok(host.textContent.includes('Select model'), 'unset Studio shows Select model rather than a chosen model');

  await act(async () => {
    setTextValue(prompt, 'a red lantern');
    prompt.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  assert.equal(send.disabled, true, 'Generate button is disabled while no model is chosen');
  assert.equal(send.getAttribute('aria-label'), 'Generate · Select model');
  await act(async () => {
    send.click();
    prompt.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  });
  await nextTask();

  assert.equal(started.length, 0, 'Generate and Enter with no model chosen must not start a job');
});
