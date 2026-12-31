import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';

import { remoteVisualizeState } from '../shared/visualize.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { useComposerSubmission } from './use-composer-submission.ts';
import {
  addVisualizePin,
  consumeVisualizeFeedback,
  removeVisualizePin,
  resetVisualizeFeedback,
  setVisualizeChoice,
  setVisualizeChoiceImage,
  setVisualizePinImage,
  updateVisualizePinNote,
  visualizeFeedbackFor,
  visualizeFeedbackPrompt,
  visualizePaneChoices,
  visualizePaneFile,
  visualizeStoredPin,
} from './visualize-feedback-store.ts';
import { applyVisualizeEvent, releaseVisualizeSession } from './visualize-store.ts';
import { resetVisualizeWindows } from './visualize-windows.ts';

const { dom } = installTestDom(null, {
  html: '<html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['sessionStorage', 'navigator'],
});
// The persistence tests below describe the desktop window; a phone browser
// (https page) keeps feedback in memory only, asserted in the last test.
const browserWindow = globalThis.window;
const desktopWindow = new Proxy(browserWindow, {
  get(target, key) {
    if (key === 'location') return { pathname: '/', protocol: 'file:', origin: 'null' };
    const value = Reflect.get(target, key);
    return typeof value === 'function' ? value.bind(target) : value;
  },
});
globalThis.window = desktopWindow;
window.mixdogDesktop = { rendererDiagnostic() {} };
dom.window.HTMLElement.prototype.attachEvent ??= () => {};
dom.window.HTMLElement.prototype.detachEvent ??= () => {};

const elementTarget = (overrides = {}) => ({
  type: 'element',
  selector: 'main > button.rename',
  html: '<button class="rename">Rename</button>',
  styles: { display: 'inline-flex', 'font-size': '14px' },
  box: { x: 120, y: 40, width: 80, height: 28 },
  path: ['Section', 'Box · Toolbar'],
  ...overrides,
});
const elementPin = (overrides = {}) => ({
  tabId: 'v1',
  tabLabel: 'Mockup',
  pane: 0,
  paneKind: 'html',
  file: 'design/mockups/a/index.html',
  note: 'Make this bigger',
  label: 'Button · Rename',
  target: elementTarget(),
  ...overrides,
});

const choice = (overrides = {}) => ({
  tabId: 'v2',
  tabLabel: 'Options',
  pane: 0,
  file: 'design/options.html',
  group: 'layout',
  choice: 'b',
  label: 'Two columns',
  ...overrides,
});

const anchoredRegionAnchor = {
  selector: '#card',
  rect: { x: 0.125, y: 0.25, width: 0.5, height: 0.5 },
  path: ['Section · Card'],
};

function queueAnchoredRegions() {
  const region = addVisualizePin(
    's1',
    elementPin({
      label: 'Region · 2 elements',
      note: 'Tighter',
      target: {
        type: 'region',
        view: { x: 0.1, y: 0.1, width: 0.5, height: 0.3 },
        elements: 2,
        anchor: anchoredRegionAnchor,
      },
    })
  );
  const legacy = addVisualizePin(
    's1',
    elementPin({ label: 'Region', note: 'Old', target: { type: 'region', view: { x: 0, y: 0, width: 1, height: 1 } } })
  );
  return { region, legacy };
}

test('a stored anchor round-trips with its fractions normalized', () => {
  resetVisualizeFeedback();
  const { region } = queueAnchoredRegions();
  const stored = {
    ...region,
    target: { ...region.target, anchor: { ...anchoredRegionAnchor, rect: { x: 0.5, y: 0, width: 0.75, height: 1 } } },
  };
  assert.deepEqual(visualizeStoredPin(stored).target.anchor, {
    selector: '#card',
    rect: { x: 0.5, y: 0, width: 0.5, height: 1 },
    path: ['Section · Card'],
  });
  assert.deepEqual(visualizeStoredPin(region), region);
  resetVisualizeFeedback();
});

test('a broken stored anchor is dropped and the pin kept', () => {
  resetVisualizeFeedback();
  const { region } = queueAnchoredRegions();
  for (const broken of [
    { selector: '', rect: anchoredRegionAnchor.rect },
    { selector: '#card', rect: { x: 0, y: 0, width: 'wide', height: 1 } },
    { selector: '#card', rect: { x: 1, y: 0, width: 1, height: 1 } },
    'body',
  ]) {
    const pin = visualizeStoredPin({ ...region, target: { ...region.target, anchor: broken } });
    assert.equal(pin.target.anchor, undefined);
    assert.equal(pin.note, 'Tighter', 'the pin itself stays');
  }
  resetVisualizeFeedback();
});

test('the message carries every pin field, the crops as numbered images, and the choices', () => {
  resetVisualizeFeedback();
  const pin = addVisualizePin('s1', elementPin({ note: 'Bigger\nand bolder' }));
  setVisualizePinImage('s1', pin.id, { data: 'PNGDATA', mimeType: 'image/png', width: 80, height: 28 });
  addVisualizePin(
    's1',
    elementPin({
      pane: 1,
      paneKind: 'image',
      file: 'shots/home.png',
      label: 'Image · Region',
      note: 'Crop tighter',
      target: {
        type: 'region',
        view: { x: 0.1, y: 0.25, width: 0.5, height: 0.125 },
        image: { x: 40, y: 50, width: 200, height: 25 },
      },
    })
  );
  addVisualizePin(
    's1',
    elementPin({
      note: 'Tighter rows',
      label: 'Region · 2 elements',
      target: { type: 'region', view: { x: 0, y: 0.5, width: 1, height: 0.25 }, elements: 2 },
    })
  );
  addVisualizePin(
    's1',
    elementPin({
      pane: 2,
      paneKind: 'video',
      file: 'clips/intro.mp4',
      label: 'Video 0:12 · Region',
      note: 'Move the subtitle up',
      target: {
        type: 'region',
        view: { x: 0.2, y: 0.8, width: 0.6, height: 0.1 },
        image: { x: 384, y: 864, width: 1152, height: 108 },
        time: 12.4,
      },
    })
  );
  setVisualizeChoice('s1', choice(), true);
  const prompt = visualizeFeedbackPrompt(visualizeFeedbackFor('s1'), 7);
  assert.equal(
    prompt.text,
    [
      '<visualize_feedback>',
      'The user left this feedback in the visualize panel. Pins are numbered; the image labelled "visualize pin N" is the crop of pin N.',
      'pin 1 · Button · Rename',
      '  note: Bigger\n    and bolder',
      '  tab: v1 "Mockup" · pane 1 · file: design/mockups/a/index.html',
      '  kind: html element',
      '  selector: main > button.rename',
      '  inside: Section › Box · Toolbar',
      '  html: <button class="rename">Rename</button>',
      '  styles: display: inline-flex; font-size: 14px',
      '  box: x 120, y 40, 80×28 (CSS px, page coordinates)',
      '  crop: image "visualize pin 1"',
      'pin 2 · Image · Region',
      '  note: Crop tighter',
      '  tab: v1 "Mockup" · pane 2 · file: shots/home.png',
      '  kind: image region',
      "  region: x 10%, y 25%, 50%×12.5% of the pane's visible view",
      '  image area: x 40, y 50, 200×25 (image px)',
      '  crop: none',
      'pin 3 · Region · 2 elements',
      '  note: Tighter rows',
      '  tab: v1 "Mockup" · pane 1 · file: design/mockups/a/index.html',
      '  kind: html region',
      "  region: x 0%, y 50%, 100%×25% of the pane's visible view",
      '  elements: 2 wholly inside the region',
      '  crop: none',
      'pin 4 · Video 0:12 · Region',
      '  note: Move the subtitle up',
      '  tab: v1 "Mockup" · pane 3 · file: clips/intro.mp4',
      '  kind: video region',
      '  time: 0:12 (12.4 s into the video)',
      "  region: x 20%, y 80%, 60%×10% of the pane's visible view",
      '  frame area: x 384, y 864, 1152×108 (video px)',
      '  crop: none',
      'choices:',
      '  - tab: v2 "Options" · file: design/options.html · group: "layout" → choice: "b" ("Two columns")',
      '</visualize_feedback>',
    ].join('\n')
  );
  assert.deepEqual(prompt.images, [
    {
      id: 7,
      name: 'visualize-pin-1.png',
      kind: 'image',
      mimeType: 'image/png',
      data: 'PNGDATA',
      token: '',
      metadataText: '[Image: visualize pin 1 · Button · Rename, 80x28]',
    },
  ]);
  assert.equal(
    prompt.display,
    [
      '1 · Button · Rename — Bigger and bolder',
      '2 · Image · Region — Crop tighter',
      '3 · Region · 2 elements — Tighter rows',
      '4 · Video 0:12 · Region — Move the subtitle up',
      '☑ Two columns',
    ].join('\n')
  );
});

test('a sent message consumes exactly what it carried', () => {
  resetVisualizeFeedback();
  addVisualizePin('s1', elementPin());
  setVisualizeChoice('s1', choice(), true);
  const sent = visualizeFeedbackFor('s1');
  const later = addVisualizePin('s1', elementPin({ note: 'later' }));
  setVisualizeChoice('s1', choice({ choice: 'c', label: 'Three' }), true);
  consumeVisualizeFeedback('s1', sent);
  const left = visualizeFeedbackFor('s1');
  assert.deepEqual(
    left.pins.map((pin) => pin.id),
    [later.id]
  );
  assert.deepEqual(
    left.choices.map((entry) => entry.choice),
    ['c']
  );
});

/** The other windows' ends of the channel this one tells its feedback on. */
function otherWindows(t) {
  let channel = null;
  Object.defineProperty(navigator, 'userAgent', { configurable: true, value: 'Electron' });
  window.BroadcastChannel = class {
    notes = [];
    constructor() {
      channel = this;
    }
    postMessage(note) {
      this.notes.push(structuredClone(note));
    }
    close() {}
  };
  t.after(() => {
    resetVisualizeWindows();
    delete window.BroadcastChannel;
    delete navigator.userAgent;
    resetVisualizeFeedback();
  });
  const marks = () => visualizePaneChoices('s1', choice().tabId, choice().pane).map((pick) => pick.choice);
  /** What another window marks once it has heard of `act`; both begin as `before` leaves them. */
  return (before, act) => {
    const begin = () => {
      resetVisualizeFeedback();
      setVisualizeChoice('s1', choice(), true);
      before();
    };
    begin();
    act();
    const note = channel.notes.at(-1);
    begin();
    channel.onmessage({ data: note });
    assert.deepEqual(visualizeFeedbackFor('s1').choices, []);
    return marks();
  };
}
const send = () => consumeVisualizeFeedback('s1', visualizeFeedbackFor('s1'));
const unpick = () => setVisualizeChoice('s1', choice(), false);

test('the window with the page goes on marking a pick sent from another one, not one removed there', (t) => {
  const marksAfter = otherWindows(t);
  const queued = () => {};
  assert.deepEqual(marksAfter(queued, send), [choice().choice]);
  assert.deepEqual(marksAfter(queued, unpick), []);
});

test('a sent pick taken back in one window is marked in no other', (t) => {
  const marksAfter = otherWindows(t);
  assert.deepEqual(marksAfter(send, unpick), []);
});

test('sent picks go with their pane, their tab and their session', (t) => {
  const pages = (count) =>
    Array.from({ length: count }, () => ({ kind: 'html', label: 'p', target: 'p.html', url: '' }));
  const show = (...tabs) => {
    const state = {
      sessionId: 's1',
      active: 'v1',
      tabs: tabs.map(([id, panes]) => ({ id, label: id, revision: 0, panes: pages(panes) })),
    };
    applyVisualizeEvent({ sessionId: 's1', state });
  };
  const marked = () =>
    [
      ['v1', 0],
      ['v1', 1],
      ['v2', 0],
    ].filter(([tabId, pane]) => visualizePaneChoices('s1', tabId, pane).length);
  t.after(() => {
    releaseVisualizeSession('s1');
    resetVisualizeFeedback();
  });
  resetVisualizeFeedback();
  show(['v1', 2], ['v2', 1]);
  setVisualizeChoice('s1', choice({ tabId: 'v1', pane: 0 }), true);
  setVisualizeChoice('s1', choice({ tabId: 'v1', pane: 1 }), true);
  setVisualizeChoice('s1', choice({ tabId: 'v2', pane: 0 }), true);
  send();
  assert.equal(marked().length, 3);
  show(['v1', 1], ['v2', 1]);
  assert.deepEqual(marked(), [
    ['v1', 0],
    ['v2', 0],
  ]);
  show(['v1', 1]);
  assert.deepEqual(marked(), [['v1', 0]]);
  releaseVisualizeSession('s1');
  assert.deepEqual(marked(), []);
  // Sent once the panel had nothing of the session left.
  setVisualizeChoice('s1', choice({ tabId: 'v1', pane: 0 }), true);
  send();
  releaseVisualizeSession('s1');
  assert.deepEqual(marked(), []);
});

test('a note edited while its message travels stays queued with the new note', () => {
  resetVisualizeFeedback();
  const edited = addVisualizePin('s1', elementPin());
  const cropped = addVisualizePin('s1', elementPin({ note: 'Other' }));
  const sent = visualizeFeedbackFor('s1');
  updateVisualizePinNote('s1', edited.id, 'Make it smaller instead');
  // A crop arriving meanwhile is no edit: that pin was sent as it is.
  setVisualizePinImage('s1', cropped.id, { data: 'PNG', mimeType: 'image/png', width: 1, height: 1 });
  consumeVisualizeFeedback('s1', sent);
  assert.deepEqual(
    visualizeFeedbackFor('s1').pins.map((pin) => [pin.id, pin.note]),
    [[edited.id, 'Make it smaller instead']]
  );
  resetVisualizeFeedback();
});

test('a remote client names files path-free in the feedback it sends', () => {
  resetVisualizeFeedback();
  const cwd = process.platform === 'win32' ? 'C:\\Users\\me\\proj' : '/home/me/proj';
  const absolute = process.platform === 'win32' ? `${cwd}\\site\\index.html` : `${cwd}/site/index.html`;
  const state = remoteVisualizeState({
    sessionId: 's1',
    active: 'v1',
    tabs: [
      {
        id: 'v1',
        label: absolute,
        remoteLabel: 'site/index.html',
        revision: 0,
        cwd,
        panes: [
          { kind: 'html', label: 'index.html', target: absolute, path: absolute, remoteTarget: 'site/index.html' },
        ],
      },
    ],
  });
  const [tab] = state.tabs;
  const [pane] = tab.panes;
  assert.equal(pane.file, undefined);
  assert.equal(visualizePaneFile(pane), 'site/index.html');
  assert.equal(visualizePaneFile({ ...pane, version: 2 }), 'site/index.html (kept version v2, read-only)');
  assert.equal(
    visualizePaneFile({ kind: 'html', label: 'a', target: absolute, url: '', file: 'site/index.html' }),
    'site/index.html'
  );
  addVisualizePin('s1', elementPin({ tabId: tab.id, tabLabel: tab.label, file: visualizePaneFile(pane) }));
  setVisualizeChoice('s1', choice({ tabId: tab.id, tabLabel: tab.label, file: visualizePaneFile(pane) }), true);
  const { text, display } = visualizeFeedbackPrompt(visualizeFeedbackFor('s1'), 1);
  for (const sent of [text, display]) assert.equal(sent.includes(cwd), false);
  assert.match(text, /file: site\/index\.html/);
});

test('a failed storage write forgets the stored queue instead of resurrecting it', async () => {
  resetVisualizeFeedback();
  const storage = dom.window.Storage.prototype;
  const setItem = storage.setItem;
  const reload = (tag) => import(`./visualize-feedback-store.ts?reload=${Date.now()}-${tag}`);
  try {
    // The first write lands; every later one fails (full or broken storage).
    let writes = 0;
    storage.setItem = function (key, value) {
      writes += 1;
      if (writes > 1) throw new dom.window.DOMException('full', 'QuotaExceededError');
      return setItem.call(this, key, value);
    };
    const pin = addVisualizePin('s1', elementPin());
    assert.equal((await reload('stored')).visualizeFeedbackFor('s1').pins.length, 1, 'the first write landed');
    setVisualizeChoice('s2', choice(), true);
    removeVisualizePin('s1', pin.id);
    assert.equal(sessionStorage.getItem('mixdog:visualize-feedback:v1'), null);
    const afterRemove = await reload('removed');
    assert.equal(afterRemove.visualizeFeedbackFor('s1').pins.length, 0, 'a removed pin never comes back');
    assert.equal(afterRemove.visualizeFeedbackFor('s2').choices.length, 0, 'nor anything else');

    // Sending one session's feedback while another still holds some.
    writes = 0;
    addVisualizePin('s1', elementPin({ note: 'Sent' }));
    setVisualizePinImage('s1', visualizeFeedbackFor('s1').pins[0].id, {
      data: 'PNGDATA',
      mimeType: 'image/png',
      width: 1,
      height: 1,
    });
    consumeVisualizeFeedback('s1', visualizeFeedbackFor('s1'));
    assert.equal(visualizeFeedbackFor('s2').choices.length, 1, 'the document keeps its live queue');
    const afterSend = await reload('sent');
    assert.equal(afterSend.visualizeFeedbackFor('s1').pins.length, 0, 'sent feedback never comes back');
    assert.equal(afterSend.visualizeFeedbackFor('s2').choices.length, 0);
    assert.equal(sessionStorage.getItem('mixdog:visualize-feedback:v1'), null);
  } finally {
    storage.setItem = setItem;
    resetVisualizeFeedback();
  }
});

test('queued feedback survives a renderer reload, crops dropped only when storage is full', async () => {
  resetVisualizeFeedback();
  const first = addVisualizePin('s1', elementPin());
  setVisualizePinImage('s1', first.id, { data: 'PNGDATA', mimeType: 'image/png', width: 80, height: 28 });
  setVisualizeChoice('s1', choice(), true);
  addVisualizePin('s2', elementPin({ note: 'Other session' }));
  // A reload: the module starts over from this window's storage.
  const reloaded = await import(`./visualize-feedback-store.ts?reload=${Date.now()}`);
  assert.deepEqual(reloaded.visualizeFeedbackFor('s1'), visualizeFeedbackFor('s1'));
  assert.equal(reloaded.visualizeFeedbackFor('s2').pins[0].note, 'Other session');
  const next = reloaded.addVisualizePin('s1', elementPin({ note: 'After reload' }));
  assert.equal(
    reloaded.visualizeFeedbackFor('s1').pins.some((pin) => pin !== next && pin.id === next.id),
    false,
    'new pins never reuse a restored id'
  );

  // Over the quota: the notes and picks are kept, the crops let go.
  const storage = dom.window.Storage.prototype;
  const setItem = storage.setItem;
  storage.setItem = function (key, value) {
    if (value.includes('PNGDATA')) throw new dom.window.DOMException('full', 'QuotaExceededError');
    return setItem.call(this, key, value);
  };
  try {
    setVisualizeChoice('s1', choice({ choice: 'a', label: 'One column' }), true);
    setVisualizeChoiceImage('s1', choice({ choice: 'a' }), {
      data: 'PNGDATA',
      mimeType: 'image/png',
      width: 40,
      height: 20,
    });
  } finally {
    storage.setItem = setItem;
  }
  const again = await import(`./visualize-feedback-store.ts?reload=${Date.now()}-2`);
  const restored = again.visualizeFeedbackFor('s1');
  assert.equal(restored.pins[0].note, 'Make this bigger');
  assert.equal(restored.pins[0].image, undefined);
  assert.equal(restored.choices[0].choice, 'a');
  assert.equal(restored.choices[0].image, undefined, 'a pick keeps its place, its thumbnail goes');

  // Sent or cleared feedback is gone after a reload too.
  consumeVisualizeFeedback('s1', visualizeFeedbackFor('s1'));
  consumeVisualizeFeedback('s2', visualizeFeedbackFor('s2'));
  const empty = await import(`./visualize-feedback-store.ts?reload=${Date.now()}-3`);
  assert.equal(empty.visualizeFeedbackFor('s1').pins.length, 0);
  assert.equal(sessionStorage.getItem('mixdog:visualize-feedback:v1'), null);
  resetVisualizeFeedback();
});

function legacyPins() {
  const legacyElement = {
    id: 'p7',
    tabId: 'v1',
    tabLabel: 'Mockup',
    pane: 0,
    paneKind: 'html',
    file: 'a.html',
    note: 'Bigger',
    label: 'button#go.primary',
    element: {
      selector: '#go',
      html: '<button id="go">Go</button>',
      styles: { color: 'red', bad: 3 },
      box: { x: 1, y: 2, width: 3, height: 4 },
    },
    image: { data: 'PNG', mimeType: 'image/png', width: 3, height: 4 },
  };
  const legacyRegion = {
    ...legacyElement,
    id: 'p8',
    pane: 1,
    paneKind: 'image',
    label: 'home.png region',
    element: undefined,
    image: undefined,
    region: { view: { x: 0.1, y: 0.2, width: 0.3, height: 0.4 }, image: { x: 1, y: 2, width: 30, height: 40 } },
  };
  return { legacyElement, legacyRegion };
}

const currentVideoPin = (current) => ({
  ...current,
  paneKind: 'video',
  label: 'Video 0:12 · Region',
  target: { type: 'region', view: { x: 0, y: 0, width: 1, height: 1 }, time: 12 },
});

test('pins stored before `target` are migrated with human labels', () => {
  const { legacyElement, legacyRegion } = legacyPins();
  assert.deepEqual(visualizeStoredPin(legacyElement), {
    id: 'p7',
    tabId: 'v1',
    tabLabel: 'Mockup',
    pane: 0,
    paneKind: 'html',
    file: 'a.html',
    note: 'Bigger',
    label: 'Button',
    target: {
      type: 'element',
      selector: '#go',
      html: '<button id="go">Go</button>',
      styles: { color: 'red' },
      box: { x: 1, y: 2, width: 3, height: 4 },
      path: [],
    },
    image: { data: 'PNG', mimeType: 'image/png', width: 3, height: 4 },
  });
  const region = visualizeStoredPin(legacyRegion);
  assert.equal(region.label, 'Image · Region');
  assert.deepEqual(region.target, {
    type: 'region',
    view: { x: 0.1, y: 0.2, width: 0.3, height: 0.4 },
    image: { x: 1, y: 2, width: 30, height: 40 },
  });
  assert.equal(visualizeStoredPin({ ...legacyElement, label: 'div.card' }).label, 'Box', 'unknown tags read as a box');
});

test('a pin in today’s shape round-trips as stored, label and all', () => {
  const current = { ...elementPin(), id: 'p9' };
  assert.deepEqual(visualizeStoredPin(current), current);
  const video = currentVideoPin(current);
  assert.deepEqual(visualizeStoredPin(video), video);
});

test('stored pins that cannot be pins of a commentable pane are dropped', () => {
  const current = { ...elementPin(), id: 'p9' };
  const video = currentVideoPin(current);
  for (const [why, broken] of [
    ['no target at all', { ...current, target: undefined }],
    ['an element pin on a region-only pane', { ...current, paneKind: 'pdf' }],
    ['a pane kind without comments', { ...video, paneKind: 'audio' }],
    ['an unknown target type', { ...current, target: { type: 'circle' } }],
    ['a region without its view', { ...video, target: { type: 'region' } }],
    ['an empty note', { ...current, note: ' ' }],
    ['a bad id', { ...current, id: 'x' }],
    ['not an object', 'pin'],
  ]) {
    assert.equal(visualizeStoredPin(broken), null, why);
  }
});

test('on a reload stored pins are migrated, broken ones gone and an emptied session dropped', async () => {
  resetVisualizeFeedback();
  const { legacyElement, legacyRegion } = legacyPins();
  const current = { ...elementPin(), id: 'p9' };
  sessionStorage.setItem(
    'mixdog:visualize-feedback:v1',
    JSON.stringify([
      ['s1', { pins: [legacyElement, { ...current, target: undefined }, legacyRegion], choices: [] }],
      ['s2', { pins: [{ junk: true }], choices: [] }],
    ])
  );
  const reloaded = await import(`./visualize-feedback-store.ts?reload=${Date.now()}-migrate`);
  assert.deepEqual(
    reloaded.visualizeFeedbackFor('s1').pins.map((pin) => [pin.id, pin.label, pin.target.type]),
    [
      ['p7', 'Button', 'element'],
      ['p8', 'Image · Region', 'region'],
    ]
  );
  assert.deepEqual(reloaded.visualizeFeedbackFor('s2'), { pins: [], choices: [], tweaks: [] });
  assert.equal(reloaded.addVisualizePin('s1', elementPin()).id, 'p9', 'ids continue past the restored ones');
  resetVisualizeFeedback();
});

function queueFeedback() {
  const pin = addVisualizePin('s1', elementPin());
  setVisualizePinImage('s1', pin.id, { data: 'PNGDATA', mimeType: 'image/png', width: 80, height: 28 });
  setVisualizeChoice('s1', choice(), true);
}

async function mountComposer({ accept = false } = {}) {
  let current;
  let submit;
  const submissions = [];
  const errors = [];
  const commands = [];
  function Harness() {
    const [draft, setDraft] = useState('');
    const [, setSubmitting] = useState(false);
    const [, setSubmissionRecoveryVersion] = useState(0);
    const draftRef = useRef(draft);
    draftRef.current = draft;
    const textarea = useRef(null);
    current = {
      setDraft,
      ...useComposerSubmission({
        turnBusy: false,
        commandBusy: false,
        recoveryScope: 'feedback-test',
        textarea,
        draftRef,
        attachmentsRef: useRef([]),
        pendingLoads: { current: 0 },
        transitioningRef: useRef(false),
        composingRef: useRef(false),
        submittingRef: useRef(false),
        submissionRetryRef: useRef(null),
        mountedRef: useRef(true),
        historyNavigation: useRef({ index: -1, seed: '' }),
        setDraft,
        setSubmitting,
        setSubmissionRecoveryVersion,
        clearNotice() {},
        setAttachmentError: (message) => {
          if (message) errors.push(message);
        },
        removeAttachments() {},
        mergeRestoredAttachments: (_attachments, text) => text,
        restoredAttachments: (_value, text) => ({ attachments: [], text }),
        executeSlash: async (raw) => {
          commands.push(raw);
          return true;
        },
        rememberPrompt() {},
        submit: async (content, options) => {
          if (submit) return submit();
          submissions.push({ content, options });
          return accept;
        },
        abort: async () => ({}),
        sessionId: 's1',
      }),
    };
    return React.createElement('textarea', { ref: textarea, value: draft, readOnly: true });
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness)));
  return {
    submissions,
    errors,
    commands,
    failSubmitWith: (error) => {
      submit = async () => {
        throw error;
      };
    },
    send: async (draft) => {
      if (draft !== undefined) await act(async () => current.setDraft(draft));
      await act(async () => current.send());
    },
    unmount: async () => {
      await act(async () => root.unmount());
      host.remove();
      resetVisualizeFeedback();
    },
  };
}

test('a refused send keeps the queued feedback and says so', async () => {
  resetVisualizeFeedback();
  queueFeedback();
  const composer = await mountComposer({ accept: false });
  try {
    await composer.send();
    assert.equal(visualizeFeedbackFor('s1').pins.length, 1);
    assert.equal(visualizeFeedbackFor('s1').choices.length, 1);
    assert.deepEqual(composer.errors, ['The message was not sent. It has been kept for retry.']);
  } finally {
    await composer.unmount();
  }
});

test('a send that throws keeps the queued feedback and shows the failure', async () => {
  resetVisualizeFeedback();
  queueFeedback();
  const composer = await mountComposer();
  try {
    composer.failSubmitWith(new Error('session transport closed'));
    await composer.send('Looks close');
    assert.equal(composer.errors.at(-1), 'session transport closed');
    assert.equal(visualizeFeedbackFor('s1').pins.length, 1);
    assert.equal(visualizeFeedbackFor('s1').choices.length, 1);
  } finally {
    await composer.unmount();
  }
});

test('a phone browser keeps visualize feedback in memory, never in storage', async () => {
  globalThis.window = browserWindow;
  try {
    resetVisualizeFeedback();
    addVisualizePin('s1', elementPin());
    assert.equal(sessionStorage.getItem('mixdog:visualize-feedback:v1'), null);
    assert.equal(visualizeFeedbackFor('s1').pins.length, 1);
  } finally {
    globalThis.window = desktopWindow;
    resetVisualizeFeedback();
  }
});
