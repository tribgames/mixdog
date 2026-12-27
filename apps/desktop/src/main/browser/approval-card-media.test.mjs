import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { captureBoundPageCardContext, cleanPageTitle, safeDataImageUrl } from './approval-card-media.ts';

function fakeNativeImage(width, height, { empty = false } = {}) {
  let curW = width;
  let curH = height;
  const img = {
    isEmpty: () => empty,
    getSize: () => ({ width: curW, height: curH }),
    crop(rect) {
      curW = rect.width;
      curH = rect.height;
      return img;
    },
    resize(opts) {
      curW = opts.width ?? curW;
      curH = opts.height ?? curH;
      return img;
    },
    toJPEG: () => Buffer.from(`jpeg:${curW}x${curH}`),
  };
  return img;
}

test('safeDataImageUrl and cleanPageTitle filter unsafe URLs and clean titles', () => {
  const png = 'data:image/png;base64,iVBORw0KGgo=';
  assert.equal(safeDataImageUrl(png), png);
  assert.equal(safeDataImageUrl('https://evil.test/icon.png'), undefined);
  assert.equal(safeDataImageUrl('javascript:alert(1)'), undefined);
  assert.equal(safeDataImageUrl('data:text/html;base64,PHNjcmlwdD4='), undefined);
  assert.equal(cleanPageTitle('  Checkout   Page \n'), 'Checkout Page');
  assert.equal(cleanPageTitle('   '), undefined);
  // A title equal to the page's URL (what Electron getTitle() returns with no <title>) is dropped.
  const callbackUrl = 'http://127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag';
  assert.equal(
    cleanPageTitle('127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag', callbackUrl),
    undefined
  );
  assert.equal(cleanPageTitle(callbackUrl, callbackUrl), undefined);
  assert.equal(cleanPageTitle('127.0.0.1:55322/signin/callback', callbackUrl), undefined);
  assert.equal(cleanPageTitle('Sign in - Callback', callbackUrl), 'Sign in - Callback');
  assert.equal(cleanPageTitle('example.com - Home', 'https://example.com/'), 'example.com - Home');
  assert.equal(cleanPageTitle('example.com/?token=abc#h', 'https://www.example.com/?token=abc#h'), undefined);

  // IDN host: Electron shows Unicode host while the URL carries punycode (and vice versa).
  const idnPunycodeUrl = 'http://xn--bcher-kva.localhost:55322/p?email=a%40b.com&code=secret#frag';
  assert.equal(cleanPageTitle('bücher.localhost:55322/p?email=a%40b.com&code=secret#frag', idnPunycodeUrl), undefined);
  assert.equal(cleanPageTitle('http://bücher.localhost:55322/p?email=a%40b.com', idnPunycodeUrl), undefined);
  assert.equal(cleanPageTitle('xn--bcher-kva.localhost:55322/p', 'http://bücher.localhost:55322/p?x=1'), undefined);
  assert.equal(cleanPageTitle('Bücher — Online Shop', idnPunycodeUrl), 'Bücher — Online Shop');

  // Long (>4096-char) URLs middle-truncated by Electron (with query tail kept, or `?` elided).
  const longPathUrl = `http://127.0.0.1:55322/${'a'.repeat(5000)}?email=a%40b.com&code=secret#frag`;
  const middleTruncPath = `127.0.0.1:55322/${'a'.repeat(2000)}…${'a'.repeat(2000)}?email=a%40b.com&code=secret#frag`;
  assert.equal(cleanPageTitle(middleTruncPath, longPathUrl), undefined);
  const middleTruncAsciiDots = `127.0.0.1:55322/${'a'.repeat(2000)}...${'a'.repeat(2000)}?email=a%40b.com`;
  assert.equal(cleanPageTitle(middleTruncAsciiDots, longPathUrl), undefined);
  const longSplitUrl = `http://127.0.0.1:55322/${'a'.repeat(2500)}?${'b'.repeat(2500)}&email=a%40b.com`;
  const middleElidedQuestion = `127.0.0.1:55322/${'a'.repeat(2000)}…${'b'.repeat(2000)}&email=a%40b.com`;
  assert.equal(cleanPageTitle(middleElidedQuestion, longSplitUrl), undefined);
  const longIdnUrl = `http://xn--bcher-kva.localhost:55322/${'a'.repeat(5000)}?email=a%40b.com`;
  const middleTruncIdn = `bücher.localhost:55322/${'a'.repeat(2000)}…${'a'.repeat(2000)}?email=a%40b.com`;
  assert.equal(cleanPageTitle(middleTruncIdn, longIdnUrl), undefined);
  // Real titles containing ellipses are preserved.
  assert.equal(cleanPageTitle('Loading… please wait', longPathUrl), 'Loading… please wait');
  assert.equal(
    cleanPageTitle('example.com/docs… Read more', 'https://example.com/docs/intro'),
    'example.com/docs… Read more'
  );
});

test('captureBoundPageCardContext withholds snapshot on populated sensitive fields across frames and on unreadable payment frames', async () => {
  const evalInHtml =
    (html, url = 'https://shop.example.com/checkout') =>
    (expression) => {
      const dom = new JSDOM(html, { url });
      for (const el of dom.window.document.querySelectorAll('input, textarea, select, iframe')) {
        el.getBoundingClientRect = () => ({ left: 10, top: 10, width: 120, height: 28, right: 130, bottom: 38 });
      }
      const prevDoc = globalThis.document;
      const prevWin = globalThis.window;
      const prevComputed = globalThis.getComputedStyle;
      globalThis.document = dom.window.document;
      globalThis.window = dom.window;
      globalThis.getComputedStyle = dom.window.getComputedStyle.bind(dom.window);
      try {
        // biome-ignore lint/security/noGlobalEval: runs real page probe against JSDOM
        return globalThis.eval(expression);
      } finally {
        if (prevDoc === undefined) delete globalThis.document;
        else globalThis.document = prevDoc;
        if (prevWin === undefined) delete globalThis.window;
        else globalThis.window = prevWin;
        if (prevComputed === undefined) delete globalThis.getComputedStyle;
        else globalThis.getComputedStyle = prevComputed;
      }
    };

  const guest = {
    isDestroyed: () => false,
    getURL: () => 'https://shop.example.com/checkout',
    getTitle: () => 'Checkout',
  };
  const favicon = 'data:image/png;base64,iVBORw0KGgo=';
  const pageIdentity = { lookup: () => ({ title: 'Checkout', favicon }) };

  // 1. User-typed card number in a plain text/tel input withholds the snapshot without calling captureScreenshot.
  let shots = 0;
  const cardNum = await captureBoundPageCardContext({
    guest,
    expectedUrl: 'https://shop.example.com/checkout',
    pageIdentity,
    evaluateFrames: async (expr) => [
      evalInHtml('<form><input type="tel" name="cardNumber" value="4111111111111111"></form>')(expr),
    ],
    captureScreenshot: async () => {
      shots += 1;
      return { bytes: Buffer.from('raw') };
    },
    decodeImage: () => fakeNativeImage(1280, 720),
  });
  assert.equal(cardNum.snapshot, undefined);
  assert.equal(cardNum.pageTitle, 'Checkout');
  assert.equal(cardNum.favicon, favicon);
  assert.equal(shots, 0);

  // 2. A password toggled to "show" (type="text" with autocomplete="current-password") withholds the snapshot.
  const shownPwd = await captureBoundPageCardContext({
    guest,
    expectedUrl: 'https://shop.example.com/checkout',
    pageIdentity,
    evaluateFrames: async (expr) => [
      evalInHtml('<form><input type="text" autocomplete="current-password" value="hunter2"></form>')(expr),
    ],
    captureScreenshot: async () => {
      shots += 1;
      return { bytes: Buffer.from('raw') };
    },
    decodeImage: () => fakeNativeImage(1280, 720),
  });
  assert.equal(shownPwd.snapshot, undefined);
  assert.equal(shots, 0);

  // 3. A populated CVV inside a child frame withholds the snapshot even when the top frame is clean.
  const childSensitive = await captureBoundPageCardContext({
    guest,
    expectedUrl: 'https://shop.example.com/checkout',
    pageIdentity,
    evaluateFrames: async (expr) => [
      evalInHtml('<form><input type="text" name="email" value="a@b.example"></form>')(expr),
      evalInHtml('<form><input type="text" name="cvv" value="999"></form>', 'https://pay.example/frame')(expr),
    ],
    captureScreenshot: async () => {
      shots += 1;
      return { bytes: Buffer.from('raw') };
    },
    decodeImage: () => fakeNativeImage(1280, 720),
  });
  assert.equal(childSensitive.snapshot, undefined);
  assert.equal(shots, 0);

  // 4. An unreadable cross-origin frame on a payment ask withholds the snapshot.
  const unreadablePayment = await captureBoundPageCardContext({
    guest,
    expectedUrl: 'https://shop.example.com/checkout',
    pageIdentity,
    payment: true,
    evaluateFrames: async () => [{ hasPopulatedSensitive: false, unreadableFrames: 1 }],
    captureScreenshot: async () => {
      shots += 1;
      return { bytes: Buffer.from('raw') };
    },
    decodeImage: () => fakeNativeImage(1280, 720),
  });
  assert.equal(unreadablePayment.snapshot, undefined);
  assert.equal(shots, 0);

  // 5. A clean page with only ordinary non-sensitive inputs captures the snapshot normally.
  const clean = await captureBoundPageCardContext({
    guest,
    expectedUrl: 'https://shop.example.com/checkout',
    pageIdentity,
    evaluateFrames: async (expr) => [
      evalInHtml('<form><input type="text" name="note" value="Leave at door"></form>')(expr),
    ],
    captureScreenshot: async () => {
      shots += 1;
      return { bytes: Buffer.from('raw') };
    },
    decodeImage: () => fakeNativeImage(1280, 720),
  });
  assert.ok(clean.snapshot?.dataUrl.startsWith('data:image/jpeg;base64,'));
  assert.equal(shots, 1);
});
