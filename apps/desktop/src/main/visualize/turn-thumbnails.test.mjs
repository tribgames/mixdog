import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { framesShowPassword, VISIBLE_PASSWORD_SCRIPT } from './export-render.ts';
import { isThumbnailRefused } from './host-export-path.ts';
import { createVisualizeService } from './service.ts';

const SESSION = 's1';
const png = (text) => Buffer.from(text);
const dataUrl = (text) => `data:image/png;base64,${png(text).toString('base64')}`;

function setup(overrides = {}) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-turn-thumbs-')));
  const cwd = join(root, 'project');
  const versions = join(root, 'versions');
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'a.html'), '<h1>one</h1>');
  writeFileSync(join(cwd, 'site', 'b.html'), '<h1>b</h1>');
  const log = [];
  const events = [];
  const hostEvents = [];
  let pictures = 0;
  const service = createVisualizeService({
    versions: { directory: versions },
    windowAvailable: () => true,
    browserAvailable: () => true,
    preparePane: async (target) => `http://127.0.0.1:1/${'t'.repeat(32)}/${target.label}`,
    publish(event) {
      events.push(event);
      if (!event.held) log.push(`publish${event.reveal ? ':reveal' : ''}`);
    },
    publishHost: (event) => hostEvents.push(event),
    watch: () => () => {},
    annotate: async () => [],
    inspect: async () => [],
    capture: async () => png('SCREEN'),
    onScreen: async () => 'visible',
    async thumbnail(_sessionId, tab) {
      log.push(`onscreen:${tab.id}`);
      return png('ONSCREEN');
    },
    async thumbnailOffscreen(_sessionId, tab, files) {
      pictures += 1;
      log.push(`offscreen:${tab.id}:${files.length}`);
      return png(`PIC${pictures}`);
    },
    delay: async () => {},
    reloadDebounceMs: 5,
    ...overrides,
  });
  const run = (action, input) => service.execute({ sessionId: SESSION, cwd, action, input });
  const shownTabs = () => events.filter((event) => !event.held).at(-1)?.state.tabs ?? [];
  return {
    cwd,
    versions,
    log,
    events,
    hostEvents,
    service,
    run,
    shownTabs,
    thumbnailOf: (tabId, version) =>
      service.command({ sessionId: SESSION, tabId, action: 'thumbnail', version }).then((result) => result?.thumbnail),
    async cleanup() {
      service.dispose();
      // A picture already handed over is still written after the close.
      await service.settled();
      rmSync(root, { recursive: true, force: true });
    },
  };
}

test('the privacy check sees only a visible password field, including inside iframe srcdoc and sandboxed frames', async () => {
  const check = (inputs, iframes = []) =>
    new Function('document', 'getComputedStyle', `return ${VISIBLE_PASSWORD_SCRIPT}`)(
      {
        querySelectorAll: (sel) => (sel === 'iframe' ? iframes : inputs),
      },
      (el) => el.style
    );
  const field = (box, style = {}) => ({
    getBoundingClientRect: () => box,
    style: { visibility: 'visible', display: 'inline-block', opacity: '1', ...style },
  });
  assert.equal(check([]), false);
  assert.equal(check([field({ width: 120, height: 24 })]), true);
  assert.equal(check([field({ width: 0, height: 0 })]), false);
  assert.equal(check([field({ width: 120, height: 24 }, { visibility: 'hidden' })]), false);
  assert.equal(check([field({ width: 120, height: 24 }, { opacity: '0' })]), false);

  // Visible iframe srcdoc containing a visible password input is caught by VISIBLE_PASSWORD_SCRIPT.
  const srcdocIframe = {
    ...field({ width: 400, height: 200 }),
    contentDocument: {
      querySelectorAll: (sel) => (sel === 'iframe' ? [] : [field({ width: 120, height: 24 })]),
    },
  };
  assert.equal(check([], [srcdocIframe]), true, 'same-origin iframe srcdoc password field is detected');
  const hiddenIframe = { ...srcdocIframe, ...field({ width: 0, height: 0 }) };
  assert.equal(check([], [hiddenIframe]), false, 'zero-size hidden iframe is ignored');

  // A web component's field sits in an open shadow tree, out of the document's own query.
  const shadowed = (inside) =>
    new Function('document', 'getComputedStyle', `return ${VISIBLE_PASSWORD_SCRIPT}`)(
      {
        querySelectorAll: (sel) =>
          sel === '*'
            ? [{ shadowRoot: { querySelectorAll: (inner) => (inner === 'input[type="password"]' ? inside : []) } }]
            : [],
      },
      (el) => el.style
    );
  assert.equal(shadowed([field({ width: 120, height: 24 })]), true, 'a field in a shadow tree is seen');
  assert.equal(shadowed([field({ width: 0, height: 0 })]), false);

  // Sandboxed / opaque-origin child frame whose contentDocument is unreadable is caught via framesShowPassword.
  const mainFrame = { isDestroyed: () => false, executeJavaScript: async () => false };
  const sandboxedSrcdoc = { isDestroyed: () => false, executeJavaScript: async () => true };
  assert.equal(await framesShowPassword([mainFrame, sandboxedSrcdoc]), true);
  assert.equal(await framesShowPassword([mainFrame]), false);

  // framesShowPassword fails closed on rejection or non-false return value.
  const failingFrame = {
    isDestroyed: () => false,
    executeJavaScript: async () => {
      throw new Error('navigation aborted');
    },
  };
  const undefinedFrame = { isDestroyed: () => false, executeJavaScript: async () => undefined };
  assert.equal(await framesShowPassword([mainFrame, failingFrame]), true, 'rejected check fails closed');
  assert.equal(await framesShowPassword([mainFrame, undefinedFrame]), true, 'non-false check result fails closed');

  // A script-less sandboxed srcdoc frame rejects executeJavaScript ("Script not run")
  // and is inspected statically via its ancestor frame instead of falsely refusing benign pages.
  const makeStaticParser = () =>
    class FakeDOMParser {
      parseFromString(html) {
        return {
          querySelector: (sel) =>
            sel === 'input[type="password"]' && /type\s*=\s*['"]?password/i.test(html) ? {} : null,
          querySelectorAll: () => [],
        };
      }
    };
  const makeParentFrame = (iframes) => ({
    isDestroyed: () => false,
    executeJavaScript: async (script) =>
      new Function('document', 'getComputedStyle', 'DOMParser', `return ${script}`)(
        {
          querySelectorAll: (sel) => (sel === 'iframe' ? iframes : []),
        },
        (el) => el.style,
        makeStaticParser()
      ),
  });
  const sandboxedIframeEl = ({ sandbox = '', srcdoc, contentDocument = null }) => ({
    ...field({ width: 400, height: 200 }),
    contentDocument,
    hasAttribute: (name) => (name === 'sandbox' ? sandbox !== null : name === 'srcdoc' ? srcdoc !== undefined : false),
    getAttribute: (name) => (name === 'sandbox' ? sandbox : name === 'srcdoc' ? srcdoc : null),
  });

  const safeParent = makeParentFrame([sandboxedIframeEl({ sandbox: '', srcdoc: '<p>hello widget</p>' })]);
  const safeChild = {
    url: 'about:srcdoc',
    parent: safeParent,
    isDestroyed: () => false,
    executeJavaScript: async () => {
      throw new Error('Script not run');
    },
  };
  assert.equal(
    await framesShowPassword([safeParent, safeChild]),
    false,
    'script-less sandboxed srcdoc without password field is allowed'
  );

  const passwordParent = makeParentFrame([sandboxedIframeEl({ sandbox: '', srcdoc: '<input type="password">' })]);
  const passwordChild = { ...safeChild, parent: passwordParent };
  assert.equal(
    await framesShowPassword([passwordParent, passwordChild]),
    true,
    'script-less sandboxed srcdoc containing a password input is refused'
  );

  const unreadableParent = makeParentFrame([sandboxedIframeEl({ sandbox: '' })]);
  const unreadableChild = {
    url: 'https://other.example/login',
    parent: unreadableParent,
    isDestroyed: () => false,
    executeJavaScript: async () => {
      throw new Error('Script not run');
    },
  };
  assert.equal(
    await framesShowPassword([unreadableParent, unreadableChild]),
    true,
    'unreadable non-srcdoc script-less frame still fails closed'
  );
});

test('an on-screen password refusal is recorded per revision across resize, re-show, activate, and version commands', async () => {
  const changes = [];
  let onscreenCalls = 0;
  let hasPassword = true;
  const t = setup({
    watch: (_path, onChange) => {
      changes.push(onChange);
      return () => {};
    },
    async thumbnail() {
      onscreenCalls += 1;
      if (hasPassword) return { png: null, refused: true };
      return { png: png('SAFE-NOW') };
    },
  });
  try {
    await t.service.setShownSessions([SESSION]);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    assert.equal(onscreenCalls, 1);
    assert.equal(t.shownTabs()[0].thumbnail, undefined);

    // Every trigger on the same revision must NOT recapture: resize drags, re-show, active click, version select, ready.
    t.service.setPanelSize({ width: 500, height: 800 });
    t.service.setPanelSize({ width: 520, height: 800 });
    t.service.setPanelSize({ width: 540, height: 800 });
    await t.service.setShownSessions(['other']);
    await t.service.setShownSessions([SESSION]);
    await t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'activate' });
    await t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'version', version: null });
    t.service.reportTabReady(SESSION, 'v1');
    await t.service.settled();
    assert.equal(onscreenCalls, 1, 'refused revision is never recaptured');

    // A new revision captures normally; unrelated errors are not misclassified as typed refusals.
    hasPassword = false;
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>no password now</h1>');
    for (const onChange of changes) onChange();
    await t.service.settled();
    assert.equal(onscreenCalls, 2, 'a new revision captures normally');
    assert.equal(t.shownTabs()[0].thumbnail, dataUrl('SAFE-NOW'));
    assert.equal(isThumbnailRefused(new Error('the page shows a password field')), false);
  } finally {
    await t.cleanup();
  }
});

test('a page that cannot be drawn is not drawn over and over once it, or its version before, was pictured without its network', async (context) => {
  context.mock.method(console, 'warn', () => {});
  let drawn = [];
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen(_sessionId, _tab, files) {
      drawn.push(readFileSync(files[0], 'utf8'));
      return drawn.length === 1 ? { png: png('BARE'), provisional: true, offline: true } : null;
    },
  });
  const bare = dataUrl('BARE');
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    for (let i = 0; i < 3; i += 1) assert.equal(await t.thumbnailOf('v1', 1), bare);
    assert.equal(drawn.length, 2, 'tried once more for the first card that asks');
    const now = Date.now();
    context.mock.method(Date, 'now', () => now + 3_600_000);
    assert.equal(await t.thumbnailOf('v1', 1), bare);
    assert.equal(drawn.length, 3, 'and again later');

    drawn = [];
    writeFileSync(join(t.cwd, 'site', 'b.html'), 'one');
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    assert.equal(await t.thumbnailOf('v2', 1), bare);
    writeFileSync(join(t.cwd, 'site', 'b.html'), 'two');
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    for (let i = 0; i < 3; i += 1) assert.equal(await t.thumbnailOf('v2', 2), undefined);
    assert.deepEqual(drawn, ['one', 'two']);
  } finally {
    await t.cleanup();
  }
});
