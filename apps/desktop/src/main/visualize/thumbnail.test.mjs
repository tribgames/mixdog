import assert from 'node:assert/strict';
import test from 'node:test';

import { settledBodyCapture } from './host.ts';

const noWait = async () => {};

test('a capture does not wait for pages that draw nothing: the others of one shown alone, or a covered tab', async () => {
  const urls = ['a', 'b'].map((lease) => `http://127.0.0.1:1/${lease.repeat(32)}/index.html`);
  const frames = urls.map((url, at) => ({
    url,
    isDestroyed: () => false,
    executeJavaScript: (script) => {
      if (script.includes('input[type="password"]')) return Promise.resolve(false);
      return at === 1 && script.includes('requestAnimationFrame') ? new Promise(() => {}) : Promise.resolve(true);
    },
  }));
  for (const frame of frames) frame.framesInSubtree = [frame];
  const picture = { isEmpty: () => false, getSize: () => ({ width: 8, height: 6 }), toBitmap: () => Buffer.alloc(4) };
  let shows = { alone: 0 };
  const window = {
    isDestroyed: () => false,
    webContents: {
      executeJavaScript: async () => ({ x: 0, y: 0, width: 8, height: 6, ...shows }),
      getZoomFactor: () => 1,
      mainFrame: { framesInSubtree: frames },
      capturePage: async () => ({ ...picture, resize: () => picture }),
    },
  };
  const tab = {
    id: 'v1',
    panes: urls.map((url) => ({ kind: 'html', label: 'index.html', target: 'index.html', url })),
  };
  const alone = await settledBodyCapture(window, 's1', tab, new AbortController().signal, noWait);
  assert.ok(alone.image);
  assert.equal(alone.settled, true);

  shows = { covered: true };
  const never = new AbortController().signal;
  assert.deepEqual(await settledBodyCapture(window, 's1', tab, never, noWait), {
    image: null,
    refused: false,
    settled: false,
    covered: true,
  });
});

test('settledBodyCapture checks password fields across framesInSubtree and fails closed on check errors before any bitmap', async () => {
  const leaseUrl = `http://127.0.0.1:1/${'a'.repeat(32)}/index.html`;
  const htmlTab = {
    id: 'v1',
    label: 'login',
    revision: 0,
    panes: [{ kind: 'html', label: 'index.html', target: 'index.html', url: leaseUrl }],
  };
  const makeWindow = (pane, children = []) => {
    let captures = 0;
    pane.framesInSubtree = [pane, ...children];
    const main = { url: 'app://panel/', isDestroyed: () => false, framesInSubtree: [] };
    main.framesInSubtree = [main, pane, ...children];
    const window = {
      isDestroyed: () => false,
      webContents: {
        executeJavaScript: async () => ({ x: 0, y: 0, width: 800, height: 600 }),
        getZoomFactor: () => 1,
        mainFrame: main,
        async capturePage() {
          captures += 1;
          return {
            isEmpty: () => false,
            getSize: () => ({ width: 800, height: 600 }),
            toBitmap: () => Buffer.alloc(4, 1),
            resize: ({ width }) => ({ toBitmap: () => Buffer.alloc(width * 4, 1) }),
          };
        },
      },
    };
    return { window, captures: () => captures };
  };

  // Visible password field inside nested srcdoc child frame is caught via pane.framesInSubtree.
  const srcdoc = {
    url: 'about:srcdoc',
    isDestroyed: () => false,
    executeJavaScript: async (script) => script.includes('input[type="password"]'),
  };
  const paneWithChild = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => !script.includes('input[type="password"]'),
  };
  const withChild = makeWindow(paneWithChild, [srcdoc]);
  assert.deepEqual(await settledBodyCapture(withChild.window, 's1', htmlTab, new AbortController().signal, noWait), {
    image: null,
    refused: true,
    settled: false,
  });
  assert.equal(withChild.captures(), 0, 'password check runs before any bitmap is taken');

  // Rejecting or returning non-false from the password check fails closed.
  const throwingPane = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => {
      if (script.includes('input[type="password"]')) throw new Error('frame detached');
      return true;
    },
  };
  const throwing = makeWindow(throwingPane);
  assert.deepEqual(await settledBodyCapture(throwing.window, 's1', htmlTab, new AbortController().signal, noWait), {
    image: null,
    refused: true,
    settled: false,
  });
  assert.equal(throwing.captures(), 0, 'rejected password check captures no bitmap');

  const ambiguousPane = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => (script.includes('input[type="password"]') ? undefined : true),
  };
  const ambiguous = makeWindow(ambiguousPane);
  assert.deepEqual(await settledBodyCapture(ambiguous.window, 's1', htmlTab, new AbortController().signal, noWait), {
    image: null,
    refused: true,
    settled: false,
  });
  assert.equal(ambiguous.captures(), 0, 'non-false password check result captures no bitmap');

  // A password field appearing during captureWindowRect (even on the final round)
  // is caught by the post-capture check and the captured image is dropped.
  let postCheckCount = 0;
  let frameSeq = 0;
  const latePasswordPane = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => {
      if (!script.includes('input[type="password"]')) return true;
      postCheckCount += 1;
      // Returns false before every capture, true immediately after the final (4th) capture.
      return postCheckCount === 8;
    },
  };
  const lateWin = makeWindow(latePasswordPane);
  lateWin.window.webContents.capturePage = async () => {
    frameSeq += 1;
    return {
      isEmpty: () => false,
      getSize: () => ({ width: 800, height: 600 }),
      toBitmap: () => Buffer.alloc(4, frameSeq),
      resize: ({ width }) => ({ toBitmap: () => Buffer.alloc(width * 4, frameSeq) }),
    };
  };
  assert.deepEqual(
    await settledBodyCapture(lateWin.window, 's1', htmlTab, new AbortController().signal, noWait),
    { image: null, refused: true, settled: false },
    'post-capture password check drops image even on final settle round'
  );
});
