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
    'HTMLSelectElement',
    'HTMLVideoElement',
    'HTMLCanvasElement',
  ],
  actEnvironment: false,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.history = dom.window.history;
dom.window.HTMLElement.prototype.attachEvent = () => {};
dom.window.HTMLElement.prototype.detachEvent = () => {};
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

// Mock Image so tests deterministically drive picture load success and failure.
let imageBehavior = 'load';
let pendingImage = null;
globalThis.Image = class FakeImage {
  naturalWidth = 0;
  naturalHeight = 0;
  onload = null;
  onerror = null;
  set src(value) {
    this._src = value;
    if (imageBehavior === 'manual') {
      pendingImage = this;
      return;
    }
    queueMicrotask(() => {
      if (imageBehavior === 'error' || !value) {
        this.onerror?.(new window.Event('error'));
        return;
      }
      this.naturalWidth = 400;
      this.naturalHeight = 300;
      this.onload?.(new window.Event('load'));
    });
  }
  get src() {
    return this._src ?? '';
  }
};

// Minimal 2D canvas context so area editor strokes can draw and report inked pixels.
const paintedCanvases = new WeakMap();
const originalGetContext = dom.window.HTMLCanvasElement.prototype.getContext;
dom.window.HTMLCanvasElement.prototype.getContext = function getContext(type) {
  if (type !== '2d') return originalGetContext?.call(this, type) ?? null;
  const canvas = this;
  return {
    canvas,
    globalCompositeOperation: 'source-over',
    fillStyle: '',
    strokeStyle: '',
    lineWidth: 1,
    lineCap: 'butt',
    lineJoin: 'miter',
    clearRect() {
      paintedCanvases.set(canvas, false);
    },
    beginPath() {},
    rect() {},
    moveTo() {},
    lineTo() {},
    closePath() {},
    fill() {
      paintedCanvases.set(canvas, this.globalCompositeOperation !== 'destination-out');
    },
    stroke() {
      paintedCanvases.set(canvas, this.globalCompositeOperation !== 'destination-out');
    },
    getImageData() {
      const hasInk = paintedCanvases.get(canvas) === true;
      return { data: new Uint8ClampedArray(hasInk ? [255, 0, 255, 255] : [0, 0, 0, 0]) };
    },
  };
};

const { __resetMobileBackForTest, useMobileBack } = await import('./mobile-back.ts');
const { StudioAreaEditor } = await import('./studio-area-editor.tsx');
const { useStudioDetailKeyboardNav } = await import('./studio-pane-detail-nav.ts');

const engine = {
  lane: 'gemini',
  laneLabel: 'Gemini',
  model: 'image-model',
  label: 'Image model',
  edits: { area: {}, retouch: {} },
};

const assets = [
  {
    id: 'a-1',
    kind: 'image',
    lane: 'gemini',
    model: 'image-model',
    prompt: 'First',
    mime: 'image/png',
    bytes: 10,
    createdAt: 20,
  },
  {
    id: 'a-2',
    kind: 'image',
    lane: 'gemini',
    model: 'image-model',
    prompt: 'Second',
    mime: 'image/png',
    bytes: 10,
    createdAt: 10,
  },
];

const dispatchKey = (target, key, init = {}) => {
  const event = new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  target.dispatchEvent(event);
  return event;
};

const flush = () => new Promise((resolve) => setTimeout(resolve, 10));

function makePointerEvent(type, init = {}) {
  const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, button: 0, ...init });
  Object.defineProperty(event, 'pointerId', { value: 1 });
  return event;
}

test('area editor keeps shortcuts after painting, closes only itself on Escape, and blocks hidden viewer arrows', async () => {
  imageBehavior = 'load';
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  let latestSelected = null;
  let editorOpen = true;
  function Harness() {
    const paneRef = useRef(null);
    const [selected, setSelected] = useState(assets[0]);
    const [painting, setPainting] = useState(true);
    latestSelected = selected;
    editorOpen = painting;
    useStudioDetailKeyboardNav(selected, assets, setSelected, paneRef, true);
    return React.createElement(
      'div',
      { ref: paneRef, className: 'studio-root', 'data-surface-active': 'true' },
      selected
        ? React.createElement(
            'div',
            { className: 'studio-detail' },
            React.createElement('p', { className: 'studio-detail-prompt' }, selected.prompt)
          )
        : null,
      painting
        ? React.createElement(StudioAreaEditor, {
            url: 'https://mixdog.test/picture.png',
            engine,
            creditLimit: null,
            onCancel: () => setPainting(false),
            onSubmit: () => {},
          })
        : null
    );
  }

  try {
    // Give the paint room non-zero layout dimensions so fit computes and canvas renders.
    const origClientWidth = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, 'clientWidth');
    const origClientHeight = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, 'clientHeight');
    Object.defineProperty(dom.window.HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 400 });
    Object.defineProperty(dom.window.HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 300 });
    try {
      await act(async () => {
        root.render(React.createElement(Harness));
        await flush();
      });

      const canvas = host.querySelector('.studio-paint canvas');
      assert.ok(canvas, 'canvas should render once picture loads');
      canvas.setPointerCapture = () => {};
      canvas.getBoundingClientRect = () => ({ left: 0, top: 0, width: 400, height: 300, right: 400, bottom: 300 });

      await act(async () => {
        canvas.dispatchEvent(makePointerEvent('pointerdown', { clientX: 40, clientY: 40 }));
        canvas.dispatchEvent(makePointerEvent('pointermove', { clientX: 80, clientY: 80 }));
        canvas.dispatchEvent(makePointerEvent('pointerup', { clientX: 80, clientY: 80 }));
      });

      assert.equal(document.activeElement, canvas, 'painting focuses the canvas inside the editor');
      const undoButton = host.querySelector('button[aria-label="Undo"]');
      const redoButton = host.querySelector('button[aria-label="Redo"]');
      assert.equal(undoButton.disabled, false, 'stroke should enable Undo');

      // Tool shortcuts B / L / R / E keep working after painting.
      for (const [key, label] of [
        ['l', 'Lasso'],
        ['r', 'Rectangle'],
        ['e', 'Eraser'],
        ['b', 'Brush'],
      ]) {
        await act(async () => {
          dispatchKey(canvas, key);
        });
        assert.equal(
          host.querySelector(`button[aria-label="${label}"]`)?.getAttribute('aria-pressed'),
          'true',
          `${key} selects ${label}`
        );
      }

      // Brush size shortcuts [ and ] keep working after painting.
      const sizeInput = host.querySelector('.studio-paint-size input[type="range"]');
      assert.equal(sizeInput.value, '40');
      await act(async () => {
        dispatchKey(canvas, ']');
      });
      assert.equal(sizeInput.value, '48');
      await act(async () => {
        dispatchKey(canvas, '[');
      });
      assert.equal(sizeInput.value, '40');

      // Ctrl+Z undoes the painted stroke.
      await act(async () => {
        dispatchKey(canvas, 'z', { ctrlKey: true });
      });
      assert.equal(undoButton.disabled, true, 'Ctrl+Z undoes the stroke');
      assert.equal(redoButton.disabled, false, 'Ctrl+Z enables Redo');

      // Even if focus falls back to document.body (e.g. a button became disabled), shortcuts still work.
      document.activeElement?.blur();
      await act(async () => {
        dispatchKey(document.body, 'y', { ctrlKey: true });
      });
      assert.equal(undoButton.disabled, false, 'Ctrl+Y redoes even when focus fell to body');

      // Arrow keys do not page the hidden detail viewer while the area editor is open.
      await act(async () => {
        dispatchKey(canvas, 'ArrowRight');
        dispatchKey(document.body, 'ArrowRight');
        dispatchKey(window, 'ArrowRight');
      });
      assert.equal(latestSelected?.id, 'a-1', 'hidden viewer must not page while area editor is open');

      // Escape closes the area editor, not the detail viewer underneath.
      await act(async () => {
        dispatchKey(canvas, 'Escape');
      });
      assert.equal(editorOpen, false, 'Escape closes the area editor');
      assert.equal(latestSelected?.id, 'a-1', 'detail viewer underneath stays open');

      // Once the editor is closed, arrows and Escape work on the detail viewer again.
      await act(async () => {
        dispatchKey(document.body, 'ArrowRight');
      });
      assert.equal(latestSelected?.id, 'a-2', 'viewer pages again after editor closes');
      await act(async () => {
        dispatchKey(document.body, 'Escape');
      });
      assert.equal(latestSelected, null, 'viewer closes on next Escape');
    } finally {
      if (origClientWidth) Object.defineProperty(dom.window.HTMLElement.prototype, 'clientWidth', origClientWidth);
      if (origClientHeight) Object.defineProperty(dom.window.HTMLElement.prototype, 'clientHeight', origClientHeight);
    }
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('area editor reports when a picture fails to load and lets the user close it', async () => {
  imageBehavior = 'error';
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  let cancelled = 0;

  try {
    await act(async () => {
      root.render(
        React.createElement(StudioAreaEditor, {
          url: 'https://mixdog.test/missing.png',
          engine,
          creditLimit: null,
          onCancel: () => {
            cancelled += 1;
          },
          onSubmit: () => {},
        })
      );
      await flush();
    });

    const alert = host.querySelector('.studio-paint-room [role="alert"]');
    assert.ok(alert, 'stage should display an alert when image fails to load');
    assert.match(alert.textContent, /Couldn't load this picture\./);
    assert.equal(host.querySelector('.studio-paint-go'), null, 'disabled Generate button is replaced on load failure');

    const closeButton = [...host.querySelectorAll('.studio-paint-actions button')].find(
      (button) => button.textContent === 'Close'
    );
    assert.ok(closeButton, 'footer offers a Close button');
    await act(async () => closeButton.click());
    assert.equal(cancelled, 1, 'Close button closes the editor');

    await act(async () => {
      dispatchKey(document.body, 'Escape');
    });
    assert.equal(cancelled, 2, 'Escape also closes the failed editor');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('area editor waits for a picture still on its way instead of calling it lost', async () => {
  imageBehavior = 'load';
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const render = (props) =>
    root.render(
      React.createElement(StudioAreaEditor, {
        engine,
        creditLimit: null,
        onCancel: () => {},
        onSubmit: () => {},
        ...props,
      })
    );

  try {
    await act(async () => {
      render({ url: '', pending: true });
      await flush();
    });
    assert.equal(host.querySelector('[role="alert"]'), null, 'a picture on its way is no failure');
    assert.ok(host.querySelector('.studio-paint-room [role="status"]'), 'the stage shows it is loading');
    assert.ok(host.querySelector('.studio-paint-go'), 'Generate stays, waiting for the picture');

    await act(async () => {
      render({ url: 'https://mixdog.test/arrived.png', pending: false });
      await flush();
    });
    assert.equal(host.querySelector('.studio-paint-room [role="status"]'), null, 'the picture has arrived');
    assert.equal(host.querySelector('[role="alert"]'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('detail viewer arrow keys act only when its Studio pane owns focus', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const sibling = document.createElement('button');
  sibling.textContent = 'Other pane button';
  document.body.append(sibling);
  const root = createRoot(host);

  let latestSelected = null;
  function Harness({ ownsPage }) {
    const paneRef = useRef(null);
    const [selected, setSelected] = useState(assets[0]);
    latestSelected = selected;
    useStudioDetailKeyboardNav(selected, assets, setSelected, paneRef, ownsPage);
    return React.createElement(
      'div',
      { ref: paneRef, className: 'studio-root' },
      selected
        ? React.createElement(
            'div',
            { className: 'studio-detail' },
            React.createElement('button', { type: 'button', className: 'viewer-btn' }, 'Inside viewer'),
            React.createElement('video', { className: 'viewer-video' }),
            React.createElement('audio', { className: 'viewer-audio' })
          )
        : null
    );
  }

  try {
    await act(async () => {
      root.render(React.createElement(Harness, { ownsPage: false }));
    });

    // Unfocused pane: page-level and other-pane arrows must not page this viewer.
    await act(async () => {
      dispatchKey(document.body, 'ArrowRight');
      dispatchKey(window, 'ArrowRight');
      dispatchKey(sibling, 'ArrowRight');
    });
    assert.equal(latestSelected?.id, 'a-1', 'unfocused Studio pane ignores arrow keys');

    // Focused pane: arrows from body or inside the viewer page it, except inside <video>.
    await act(async () => {
      root.render(React.createElement(Harness, { ownsPage: true }));
    });
    await act(async () => {
      dispatchKey(host.querySelector('.viewer-video'), 'ArrowRight');
    });
    assert.equal(latestSelected?.id, 'a-1', 'video retains its own arrow keys');
    await act(async () => {
      dispatchKey(host.querySelector('.viewer-audio'), 'ArrowRight');
    });
    assert.equal(latestSelected?.id, 'a-1', 'an audio player retains its own arrow keys');

    await act(async () => {
      dispatchKey(sibling, 'ArrowRight');
    });
    assert.equal(latestSelected?.id, 'a-1', 'focus in another pane still does not page this viewer');

    await act(async () => {
      dispatchKey(document.body, 'ArrowRight');
    });
    assert.equal(latestSelected?.id, 'a-2', 'focused pane pages on page-level ArrowRight');

    await act(async () => {
      dispatchKey(host.querySelector('.viewer-btn'), 'ArrowLeft');
    });
    assert.equal(latestSelected?.id, 'a-1', 'focus inside the viewer pages on ArrowLeft');
  } finally {
    await act(async () => root.unmount());
    host.remove();
    sibling.remove();
  }
});

test('Shift+Tab stays trapped inside the area editor and Escape closes it even if focus reaches the pane beneath', async () => {
  imageBehavior = 'load';
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  let latestSelected = null;
  let editorOpen = true;
  function Harness() {
    const paneRef = useRef(null);
    const [selected, setSelected] = useState(assets[0]);
    const [painting, setPainting] = useState(true);
    latestSelected = selected;
    editorOpen = painting;
    useStudioDetailKeyboardNav(selected, assets, setSelected, paneRef, true);
    return React.createElement(
      'div',
      { ref: paneRef, className: 'studio-root', 'data-surface-active': 'true' },
      selected
        ? React.createElement(
            'div',
            { className: 'studio-detail' },
            React.createElement('button', { type: 'button', className: 'viewer-underneath' }, 'Underneath')
          )
        : null,
      painting
        ? React.createElement(StudioAreaEditor, {
            url: 'https://mixdog.test/picture.png',
            engine,
            creditLimit: null,
            onCancel: () => setPainting(false),
            onSubmit: () => {},
          })
        : null
    );
  }

  try {
    const origClientWidth = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, 'clientWidth');
    const origClientHeight = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, 'clientHeight');
    Object.defineProperty(dom.window.HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 400 });
    Object.defineProperty(dom.window.HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 300 });
    try {
      await act(async () => {
        root.render(React.createElement(Harness));
        await flush();
      });

      const editor = host.querySelector('.studio-paint');
      const headerClose = editor.querySelector('button.studio-detail-close');
      const cancelButton = [...editor.querySelectorAll('.studio-paint-actions button')].find(
        (button) => button.textContent === 'Cancel'
      );
      headerClose.focus();
      await act(async () => {
        const shiftTab = dispatchKey(headerClose, 'Tab', { shiftKey: true });
        assert.equal(shiftTab.defaultPrevented, true, 'Shift+Tab on first editor control is trapped');
      });
      assert.equal(document.activeElement, cancelButton, 'Shift+Tab wraps to last enabled editor control');

      await act(async () => {
        const forwardTab = dispatchKey(cancelButton, 'Tab');
        assert.equal(forwardTab.defaultPrevented, true, 'Tab on last editor control is trapped');
      });
      assert.equal(document.activeElement, headerClose, 'Tab wraps back to first editor control');

      const canvas = editor.querySelector('canvas');
      canvas.focus();
      await act(async () => {
        const canvasShiftTab = dispatchKey(canvas, 'Tab', { shiftKey: true });
        assert.equal(canvasShiftTab.defaultPrevented, true, 'Shift+Tab from canvas stays inside editor');
      });
      assert.equal(document.activeElement, cancelButton);

      // Even if focus ends up on the viewer underneath inside the same pane, Escape closes the editor.
      const viewerButton = host.querySelector('.viewer-underneath');
      viewerButton.focus();
      await act(async () => {
        dispatchKey(viewerButton, 'Escape');
      });
      assert.equal(editorOpen, false, 'Escape closes the area editor');
      assert.equal(latestSelected?.id, 'a-1', 'detail viewer underneath stays open');
    } finally {
      if (origClientWidth) Object.defineProperty(dom.window.HTMLElement.prototype, 'clientWidth', origClientWidth);
      if (origClientHeight) Object.defineProperty(dom.window.HTMLElement.prototype, 'clientHeight', origClientHeight);
    }
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('failed picture load only moves focus to Close when the editor still holds focus', async () => {
  imageBehavior = 'manual';
  pendingImage = null;
  const host = document.createElement('div');
  const otherPaneInput = document.createElement('textarea');
  document.body.append(host, otherPaneInput);
  const root = createRoot(host);

  try {
    await act(async () => {
      root.render(
        React.createElement(StudioAreaEditor, {
          url: 'https://mixdog.test/slow-broken.png',
          engine,
          creditLimit: null,
          onCancel: () => {},
          onSubmit: () => {},
        })
      );
    });

    // Move focus to another pane before the image error settles.
    otherPaneInput.focus();
    assert.equal(document.activeElement, otherPaneInput);
    await act(async () => {
      pendingImage.onerror?.(new window.Event('error'));
      await flush();
    });
    assert.ok(host.querySelector('.studio-paint-room [role="alert"]'), 'error alert renders');
    assert.equal(document.activeElement, otherPaneInput, 'failed load must not steal focus from another pane');

    // When focus IS inside the editor on failure, Close receives focus.
    pendingImage = null;
    await act(async () => {
      root.render(
        React.createElement(StudioAreaEditor, {
          url: 'https://mixdog.test/another-broken.png',
          engine,
          creditLimit: null,
          onCancel: () => {},
          onSubmit: () => {},
        })
      );
    });
    const prompt = host.querySelector('.studio-paint-prompt');
    prompt.focus();
    await act(async () => {
      pendingImage.onerror?.(new window.Event('error'));
      await flush();
    });
    const closeButton = [...host.querySelectorAll('.studio-paint-actions button')].find(
      (button) => button.textContent === 'Close'
    );
    assert.equal(document.activeElement, closeButton, 'Close takes focus when editor still held focus');
  } finally {
    imageBehavior = 'load';
    pendingImage = null;
    await act(async () => root.unmount());
    host.remove();
    otherPaneInput.remove();
  }
});

test('brush-size slider keeps its arrow keys while letter and undo shortcuts still work', async () => {
  imageBehavior = 'load';
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  let latestSelected = null;
  function Harness() {
    const paneRef = useRef(null);
    const [selected, setSelected] = useState(assets[0]);
    latestSelected = selected;
    useStudioDetailKeyboardNav(selected, assets, setSelected, paneRef, true);
    return React.createElement(
      'div',
      { ref: paneRef, className: 'studio-root', 'data-surface-active': 'true' },
      React.createElement('div', { className: 'studio-detail' }),
      React.createElement(StudioAreaEditor, {
        url: 'https://mixdog.test/picture.png',
        engine,
        creditLimit: null,
        onCancel: () => {},
        onSubmit: () => {},
      })
    );
  }

  try {
    const origClientWidth = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, 'clientWidth');
    const origClientHeight = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, 'clientHeight');
    Object.defineProperty(dom.window.HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 400 });
    Object.defineProperty(dom.window.HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 300 });
    try {
      await act(async () => {
        root.render(React.createElement(Harness));
        await flush();
      });

      const canvas = host.querySelector('.studio-paint canvas');
      canvas.setPointerCapture = () => {};
      canvas.getBoundingClientRect = () => ({ left: 0, top: 0, width: 400, height: 300, right: 400, bottom: 300 });
      await act(async () => {
        canvas.dispatchEvent(makePointerEvent('pointerdown', { clientX: 20, clientY: 20 }));
        canvas.dispatchEvent(makePointerEvent('pointerup', { clientX: 40, clientY: 40 }));
      });

      const slider = host.querySelector('.studio-paint-size input[type="range"]');
      slider.focus();
      assert.equal(document.activeElement, slider);

      // Slider keeps its own arrow keys and does not page the hidden detail viewer.
      await act(async () => {
        const right = dispatchKey(slider, 'ArrowRight');
        assert.equal(right.defaultPrevented, false, 'slider keeps native ArrowRight');
      });
      assert.equal(latestSelected?.id, 'a-1', 'hidden detail viewer stays put');

      // Tool, size, and undo/redo shortcuts keep working while the slider holds focus.
      await act(async () => {
        dispatchKey(slider, 'e');
      });
      assert.equal(host.querySelector('button[aria-label="Eraser"]')?.getAttribute('aria-pressed'), 'true');

      await act(async () => {
        dispatchKey(slider, ']');
      });
      assert.equal(slider.value, '48');

      const undoButton = host.querySelector('button[aria-label="Undo"]');
      const redoButton = host.querySelector('button[aria-label="Redo"]');
      await act(async () => {
        dispatchKey(slider, 'z', { ctrlKey: true });
      });
      assert.equal(undoButton.disabled, true, 'Ctrl+Z undoes while slider is focused');
      assert.equal(redoButton.disabled, false);

      await act(async () => {
        dispatchKey(slider, 'y', { ctrlKey: true });
      });
      assert.equal(undoButton.disabled, false, 'Ctrl+Y redoes while slider is focused');
    } finally {
      if (origClientWidth) Object.defineProperty(dom.window.HTMLElement.prototype, 'clientWidth', origClientWidth);
      if (origClientHeight) Object.defineProperty(dom.window.HTMLElement.prototype, 'clientHeight', origClientHeight);
    }
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('phone/web Back closes the area editor before the detail viewer underneath', async () => {
  imageBehavior = 'load';
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  __resetMobileBackForTest();
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  let latestSelected = null;
  let editorOpen = true;
  function Harness() {
    const [selected, setSelected] = useState(assets[0]);
    const [painting, setPainting] = useState(true);
    latestSelected = selected;
    editorOpen = painting;
    useMobileBack(Boolean(selected), () => setSelected(null));
    return React.createElement(
      'div',
      { className: 'studio-root', 'data-surface-active': 'true' },
      painting
        ? React.createElement(StudioAreaEditor, {
            url: 'https://mixdog.test/picture.png',
            engine,
            creditLimit: null,
            onCancel: () => setPainting(false),
            onSubmit: () => {},
          })
        : null
    );
  }

  const pressBack = () =>
    act(
      () =>
        new Promise((resolve, reject) => {
          const timer = setTimeout(() => {
            dom.window.removeEventListener('popstate', onPop);
            reject(new Error('popstate never arrived'));
          }, 2_000);
          function onPop() {
            clearTimeout(timer);
            dom.window.removeEventListener('popstate', onPop);
            setTimeout(resolve, 0);
          }
          dom.window.addEventListener('popstate', onPop);
          dom.window.history.back();
        })
    );

  try {
    await act(async () => {
      root.render(React.createElement(Harness));
      await flush();
    });

    await pressBack();
    assert.equal(editorOpen, false, 'first Back closes the area editor');
    assert.equal(latestSelected?.id, 'a-1', 'detail viewer underneath stays open after first Back');

    await pressBack();
    assert.equal(latestSelected, null, 'second Back closes the detail viewer');
  } finally {
    await act(async () => root.unmount());
    __resetMobileBackForTest();
    document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
    host.remove();
  }
});
