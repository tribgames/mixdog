import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import { browserNotApproved, createBrowserActionApproval, PAYMENT_CHECK_FAILED } from './action-approval.ts';
import {
  approvalInspectExpression,
  approvalInspectRefFunction,
  inspectApprovalTargets,
  parseInspectedDomFacts,
} from './approval-inspect.ts';
import { siteGrantAction } from './approval-dialog.ts';
import { pageHasPayment } from './payment-evidence.ts';

const target = () => ({ url: 'https://fixture.example/', identity: 'session:p1:d1' });
test('action policy denies before asking and rejects invalid policy names', async () => {
  let asks = 0;
  const approval = createBrowserActionApproval({
    denyActions: 'click',
    confirmActions: '*',
    ask: async () => {
      asks++;
      return true;
    },
  });
  await assert.rejects(approval.approve({ action: 'sequence', steps: [{ action: 'click' }] }, target), /denied/);
  assert.equal(asks, 0);
  await assert.rejects(
    createBrowserActionApproval({ denyActions: 'typo', ask: async () => true }).approve({ action: 'read' }, target),
    /invalid/
  );
});

test('human approval is one-shot and cannot survive cancellation, target, address or argument changes', async () => {
  for (const variant of ['allow', 'deny', 'target', 'url', 'args', 'cancel']) {
    let identity = 'p1';
    let url = 'https://fixture.example/';
    let asks = 0;
    const command = { action: 'click', ref: 'r1' };
    const controller = new AbortController();
    const approval = createBrowserActionApproval({
      confirmActions: 'click',
      ask: async () => {
        asks++;
        if (variant === 'target') identity = 'p2';
        if (variant === 'url') url = 'https://elsewhere.example/';
        if (variant === 'args') command.ref = 'r2';
        if (variant === 'cancel') controller.abort(new Error('cancelled'));
        return variant !== 'deny';
      },
    });
    const run = () => approval.approve(command, () => ({ url, identity }), controller.signal);
    if (variant === 'allow') {
      await run();
      await run();
      assert.equal(asks, 2);
    } else {
      const refusal =
        { deny: /was not approved\./, cancel: /cancelled/ }[variant] || /target changed; nothing was dispatched/;
      await assert.rejects(run(), refusal, variant);
    }
  }
});

test('approval masks values unless probe positively proves non-secret and strips locator values', async () => {
  const shown = [];
  const approval = createBrowserActionApproval({
    confirmActions: 'fill',
    ask: async (request) => {
      shown.push(request);
      return true;
    },
  });
  for (const spec of [
    { name: 'Open https://fixture.example/?token=approval-secret' },
    { selector: 'input[value="typed-private-value"][href="https://fixture.example/?token=approval-secret"]' },
    { role: 'textbox', name: 'Password' },
  ]) {
    await approval.approve({ action: 'fill', target: spec, text: 'typed-private-value' }, target);
  }
  assert.match(shown[0].target, /REDACTED/);
  assert.match(shown[1].details, /REDACTED/);
  assert.match(shown[1].details, /\[value="••••"\]/);
  assert.equal(shown[2].target, 'Password');
  assert.equal(shown[2].steps[0].value, '••••');
  assert.equal(shown[2].steps[0].masked, true);
  assert.match(shown[2].details, /value="••••"/);
  assert.doesNotMatch(JSON.stringify(shown), /approval-secret/);
  assert.doesNotMatch(JSON.stringify(shown), /typed-private-value/);
});

test('rules 1 & 2: Enter/newline always ask, opener exemption never applies to send words, button-like clicks probe payment, payment floor holds with confirmSubmit=false', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request.action);
      return true;
    },
  });
  await approval.approve({ action: 'fill', ref: 'p1-s1-e1', text: 'x', submit: true }, target);
  await approval.approve({ action: 'press', key: 'Enter' }, target);
  await approval.approve({ action: 'press', key: 'Ctrl+Enter', dom: { resolved: true, role: 'textarea' } }, target);
  await approval.approve({ action: 'type', text: 'hello\n', dom: { resolved: true, role: 'textbox' } }, target);
  await approval.approve({ action: 'click', target: { role: 'button', name: 'Reply' } }, target);
  await approval.approve({ action: 'click', target: { role: 'button', name: 'Comment' } }, target);
  await approval.approve(
    { action: 'click', target: { role: 'button', name: 'New post' }, dom: { resolved: true } },
    target
  );
  // A send word asks on a real navigating link too.
  await approval.approve(
    { action: 'click', target: { role: 'link', name: 'Send' }, dom: { resolved: true, isNavigatingLink: true } },
    target
  );
  await approval.approve(
    { action: 'sequence', steps: [{ action: 'type', ref: 'r', text: 'a', submit: true }] },
    target
  );
  assert.deepEqual(asked, ['fill', 'press', 'press', 'type', 'click', 'click', 'click', 'click', 'sequence']);
  // Links without a send word and non-send clicks (with clear payment) skip asking.
  await approval.approve(
    { action: 'click', target: { role: 'link', name: 'Pricing' }, dom: { resolved: true, isNavigatingLink: true } },
    target
  );
  await approval.approve({ action: 'click', target: { role: 'button', name: 'Open menu' } }, target);
  await approval.approve({ action: 'press', key: 'Tab', dom: { resolved: true } }, target);
  assert.equal(asked.length, 9, 'only links without a send word and clear non-send clicks skip');
  const denied = createBrowserActionApproval({ ask: async () => false });
  await assert.rejects(
    denied.approve({ action: 'press', key: 'Enter' }, target),
    (error) => error.message === browserNotApproved()
  );
  // confirmSubmit:false skips non-payment submits (attended and unattended) and asks only on certain payment.
  const floorAsked = [];
  const off = createBrowserActionApproval({
    confirmSubmit: false,
    ask: async (request) => {
      floorAsked.push([Boolean(request.unattended), request.payment === true]);
      return true;
    },
  });
  await off.approve({ action: 'press', key: 'Enter' }, target, undefined, undefined, undefined, async () => false);
  await off.approve({ action: 'press', key: 'Enter' }, target, undefined, undefined, undefined, async () => true);
  await off.approve(
    { action: 'press', key: 'Enter', unattended_run: true },
    target,
    undefined,
    undefined,
    undefined,
    async () => false
  );
  await off.approve(
    { action: 'press', key: 'Enter', unattended_run: true },
    target,
    undefined,
    undefined,
    undefined,
    async () => true
  );
  assert.deepEqual(floorAsked, [
    [false, true],
    [true, true],
  ]);
  // A plain button-like "Next" click without payment raises no card; certain payment asks.
  const nextAsked = [];
  const plainClickApproval = createBrowserActionApproval({
    ask: async (request) => {
      nextAsked.push(request);
      return true;
    },
  });
  await plainClickApproval.approve(
    {
      action: 'click',
      target: { role: 'button', name: 'Next' },
      dom: { resolved: true, text: 'Next', isButtonLike: true },
    },
    target,
    undefined,
    undefined,
    undefined,
    async () => false
  );
  assert.equal(nextAsked.length, 0, 'plain Next click without payment raises no card');
  await plainClickApproval.approve(
    {
      action: 'click',
      target: { role: 'button', name: 'Next' },
      dom: { resolved: true, text: 'Next', isButtonLike: true },
    },
    target,
    undefined,
    undefined,
    undefined,
    async () => true
  );
  assert.equal(nextAsked.length, 1, 'certain payment still asks even on a plain button click');
  assert.equal(nextAsked[0].payment, true);
});

test('an upload approval is bound to the receiving frame: a changed frame refuses, an unchanged one hands the key on', async () => {
  for (const variant of ['same', 'url', 'session', 'gone']) {
    let calls = 0;
    const approval = createBrowserActionApproval({ ask: async () => true });
    const run = approval.approve(
      { action: 'upload', ref: 'r1', paths: [process.execPath] },
      target,
      undefined,
      async () => {
        calls++;
        if (calls === 1 || variant === 'same')
          return { key: 's1\nhttps://a.example/frame', url: 'https://a.example/frame' };
        if (variant === 'gone') throw new Error('ref r1 is stale');
        return variant === 'url'
          ? { key: 's1\nhttps://b.example/frame', url: 'https://b.example/frame' }
          : { key: 's2\nhttps://a.example/frame', url: 'https://a.example/frame' };
      }
    );
    if (variant === 'same') assert.deepEqual(await run, { receiver: 's1\nhttps://a.example/frame', payment: false });
    else await assert.rejects(run, variant === 'gone' ? /stale/ : /target changed; nothing was dispatched/, variant);
  }
});

test('rule 3: element binding invalidates any kind when the live element changes between ask and dispatch', async () => {
  let key = 'key-before';
  const approval = createBrowserActionApproval({
    ask: async () => {
      key = 'key-after';
      return true;
    },
  });
  await assert.rejects(
    approval.approve(
      { action: 'click', target: { role: 'button', name: 'Send' } },
      target,
      undefined,
      undefined,
      undefined,
      async () => false,
      async () => [{ resolved: true, label: 'Send', text: 'Send', isSubmitControl: true, elementKey: key }]
    ),
    /target changed; nothing was dispatched/
  );
});

test('approval-inspect.js reads the text a target sends from the editor that belongs to it', () => {
  // jsdom lays nothing out and knows no contenteditable.
  const prepare = (window) => {
    window.Element.prototype.getBoundingClientRect = () => ({
      width: 200,
      height: 40,
      top: 0,
      left: 0,
      right: 200,
      bottom: 40,
    });
    Object.defineProperty(window.HTMLElement.prototype, 'isContentEditable', {
      get() {
        return Boolean(this.closest('[contenteditable="true"]'));
      },
    });
  };
  const open = (html) => {
    const { window } = new JSDOM(html, { url: 'https://social.example/', runScripts: 'outside-only' });
    prepare(window);
    return window;
  };
  const read = (window, selector) => {
    window.target = window.document.querySelector(selector);
    return window.eval(`(${approvalInspectRefFunction()}).call(window.target)`);
  };
  const readFocus = (window) => window.eval(approvalInspectExpression([{ useActive: true }]))[0];
  const inspect = (html, selector, focus) => {
    const window = open(html);
    if (focus) window.document.querySelector(selector).focus();
    const facts = focus ? readFocus(window) : read(window, selector);
    return { editor: facts.isMultiLineEditor === true, sent: facts.sentText?.text, masked: facts.sentText?.masked };
  };
  const text = (html, selector) => inspect(html, selector).sent;
  // Enter: the focused editor itself.
  assert.deepEqual(inspect('<textarea>a\n\nb\n</textarea>', 'textarea', true), {
    editor: true,
    sent: 'a\n\nb',
    masked: false,
  });
  assert.deepEqual(inspect('<div tabindex="0" contenteditable="true" role="textbox">hi</div>', 'div', true), {
    editor: true,
    sent: 'hi',
    masked: false,
  });
  assert.deepEqual(inspect('<textarea>  </textarea>', 'textarea', true), {
    editor: true,
    sent: undefined,
    masked: undefined,
  });
  assert.deepEqual(inspect('<input value="shoes"><textarea>draft</textarea>', 'input', true), {
    editor: false,
    sent: undefined,
    masked: undefined,
  });
  assert.equal(inspect('<textarea aria-label="password">x</textarea>', 'textarea', true).masked, true);
  // What Chrome's innerText answers for `A`, an empty line and `B` in blocks of `<div>` and of `<p>`.
  for (const innerText of ['A\n\n\nB', 'A\n\n\n\n\nB', 'A\n\u00a0\n\nB\n']) {
    const window = open('<div tabindex="0" contenteditable="true"></div>');
    const editor = window.document.querySelector('div');
    Object.assign(editor, { innerText });
    editor.focus();
    assert.equal(readFocus(window).sentText.text, 'A\n\nB', JSON.stringify(innerText));
  }
  assert.equal(text('<form><textarea>A\n\n\nB</textarea><button>Post</button></form>', 'button'), 'A\n\n\nB');
  assert.equal(
    text('<div contenteditable="true" role="combobox">@kim hi</div><button>Reply</button>', 'button'),
    '@kim hi'
  );
  // A search is no sent text, whatever element it is typed into.
  for (const html of [
    '<form role="search"><textarea role="combobox">shoes</textarea></form>',
    '<search><textarea>shoes</textarea></search>',
    '<textarea role="searchbox">shoes</textarea>',
    '<textarea enterkeyhint="search">shoes</textarea>',
    '<textarea aria-multiline="false">shoes</textarea>',
    '<div role="search"><div tabindex="0" contenteditable="true">shoes</div></div>',
    '<form><input value="ann"><input type="password" value="p"></form>',
    '<div role="dialog"><input type="search" value="shoes"><textarea>draft</textarea></div>',
  ]) {
    const { editor, sent } = inspect(html, 'textarea, [contenteditable], input', true);
    assert.deepEqual([editor, sent], [false, undefined], html);
  }
  // Enter in a single-line field sends the text its form or dialog holds.
  for (const [open, close] of [
    ['<form>', '</form>'],
    ['<div role="dialog">', '</div>'],
  ]) {
    const html = `${open}<input value="Title"><textarea>body</textarea>${close}`;
    assert.deepEqual(inspect(html, 'input', true), { editor: false, sent: 'body', masked: false }, html);
  }
  // Click: the control's own form or dialog.
  const other = '<textarea>other draft</textarea>';
  assert.equal(text(`${other}<form><textarea>mine</textarea><button>Post</button></form>`, 'button'), 'mine');
  assert.equal(
    text(
      `${other}<div role="dialog"><p contenteditable="true">one</p><p contenteditable="true">two</p><button>Post</button></div>`,
      'button'
    ),
    'one\n\ntwo'
  );
  // Else the nearest ancestor that holds exactly one.
  assert.equal(
    text(`${other}<div><div><textarea>near</textarea></div><div><button>Reply</button></div></div>`, 'button'),
    'near'
  );
  assert.equal(text(`${other}<textarea>second</textarea><button>Reply</button>`, 'button'), undefined);
  // The second click of a publish dialog reaches the editor behind it; a field of its own is what it sends.
  assert.equal(
    text(`<main aria-hidden="true">${other}</main><div role="dialog"><button>Publish</button></div>`, 'button'),
    'other draft'
  );
  assert.equal(text(`${other}<form><input value="single line"><button>Reply</button></form>`, 'button'), undefined);
  assert.equal(text('<textarea style="display:none">hidden</textarea><button>Post</button>', 'button'), undefined);

  // A long text comes back cut to what a reply carries, with what tells the whole from another.
  const long = (value, targets = 1) => {
    const window = open('<textarea></textarea>');
    const area = window.document.querySelector('textarea');
    area.value = value;
    area.focus();
    return window.eval(approvalInspectExpression(Array.from({ length: targets }, () => ({ useActive: true }))));
  };
  const korean = '\uac00'.repeat(102_400);
  // What a card takes changes of is handed back whole.
  const whole = long(korean.slice(0, 40_000))[0].sentText;
  assert.deepEqual([whole.text, whole.omitted], [korean.slice(0, 40_000), undefined]);
  const reply = long(korean);
  assert.ok(Buffer.byteLength(JSON.stringify(reply)) < 130 * 1024);
  const [{ sentText: cut }] = reply;
  assert.deepEqual([cut.text, cut.omitted], [korean.slice(0, 43_690), 102_400 - 43_690]);
  assert.notEqual(long(`${korean.slice(1)}!`)[0].sentText.textKey, cut.textKey);
  assert.equal(long(`${'a'.repeat(131_071)}\u{1F600}`)[0].sentText.text.length, 131_071);
  const several = long(korean, 3);
  assert.ok(Buffer.byteLength(JSON.stringify(several)) < 192 * 1024);
  assert.deepEqual(
    Array.from(several, ({ sentText }) => sentText.text.length),
    [43_690, 5_461, 5_461]
  );

  // Beside it: the filled single-line fields of its scope, never the editor's own text, a secret masked.
  const draft =
    '<input aria-label="Search" value="x"><div id="page"><section><input aria-label="To" value="ann"><input aria-label="Cc"><input aria-label="password" value="p">' +
    '<div><textarea>hi</textarea></div><button>Reply</button></section></div>';
  const window = open(draft);
  const rows = (sent) => Array.from(sent.fields, ({ label, value }) => [label, value]);
  const first = read(window, 'button').sentText;
  assert.deepEqual(rows(first), [
    ['To', 'ann'],
    ['password', '••••'],
  ]);
  assert.equal(first.enclosed, false);
  window.document.querySelector('textarea').focus();
  assert.deepEqual(readFocus(window).sentText, first, 'Enter and a click send the same draft');
  window.document.querySelector('[aria-label="password"]').value = 'q';
  assert.notEqual(read(window, 'button').sentText.fieldsKey, first.fieldsKey, 'a masked value is bound too');
  assert.deepEqual(
    rows(
      read(
        open('<form><input aria-label="Title" value="T"><textarea>b</textarea><button>Submit</button></form>'),
        'button'
      ).sentText
    ),
    [['Title', 'T']]
  );

  // The editor keeps its key under a publish dialog; a new composer has another.
  window.document.body.insertAdjacentHTML(
    'beforeend',
    '<div role="dialog"><button id="publish">Publish</button></div>'
  );
  assert.equal(read(window, '#publish').sentText.editorKey, first.editorKey);
  window.document.querySelector('textarea').outerHTML = '<textarea>hi</textarea>';
  assert.notEqual(read(window, '#publish').sentText.editorKey, first.editorKey);

  // An editor in a frame of the same origin, made editable either way.
  for (const editable of ['body', 'designMode']) {
    const page = open('<form><input aria-label="Title" value="T"><iframe></iframe><button>Submit</button></form>');
    const frame = page.document.querySelector('iframe');
    prepare(frame.contentWindow);
    const inner = frame.contentDocument;
    inner.body.innerHTML = '<p>framed</p>';
    if (editable === 'body') inner.body.setAttribute('contenteditable', 'true');
    else inner.designMode = 'on';
    const outside = read(page, 'button').sentText;
    assert.deepEqual([outside.text, outside.enclosed, rows(outside)], ['framed', true, [['Title', 'T']]], editable);
    frame.focus();
    const focused = readFocus(page).frameFocus;
    assert.equal(focused.isMultiLineEditor, true, editable);
    assert.deepEqual([focused.sentText.text, focused.sentText.editorKey], ['framed', outside.editorKey], editable);
  }
  // A send control inside the frame, for an editor in the page around it.
  const page = open('<div><textarea>around</textarea><iframe></iframe></div>');
  const { contentWindow, contentDocument } = page.document.querySelector('iframe');
  prepare(contentWindow);
  contentDocument.body.innerHTML =
    '<form method="post"><input type="hidden" name="_method" value="delete"><button>Remove</button></form>';
  contentDocument.querySelector('button').focus();
  page.document.querySelector('iframe').focus();
  const { resolved, frameFocus } = readFocus(page);
  assert.deepEqual(
    [resolved, frameFocus.resolved, frameFocus.isSubmitControl, frameFocus.isDeleteForm],
    [false, true, true, true]
  );
  contentDocument.body.innerHTML = '<button>Send</button>';
  page.inner = contentDocument.querySelector('button');
  assert.equal(page.eval(`(${approvalInspectRefFunction()}).call(window.inner)`).sentText.text, 'around');
});

test('rule 9: real-probe harness drives approval-inspect.js and payment-evidence.js end-to-end against real DOMs', async () => {
  function createRealDomHarness(html, url = 'https://shop.example/checkout', childHtmls = []) {
    const makeDom = (markup, frameUrl) => {
      const dom = new JSDOM(markup, { url: frameUrl });
      dom.window.Element.prototype.getBoundingClientRect = () => ({
        width: 200,
        height: 40,
        top: 0,
        left: 0,
        right: 200,
        bottom: 40,
      });
      return dom;
    };
    const topDom = makeDom(html, url);
    const childDoms = childHtmls.map((c) => makeDom(c.html, c.url));
    const evalIn = (dom) => async (expression) => {
      const prevDoc = globalThis.document;
      const prevWin = globalThis.window;
      const prevComputed = globalThis.getComputedStyle;
      const prevLocation = globalThis.location;
      globalThis.document = dom.window.document;
      globalThis.window = dom.window;
      globalThis.getComputedStyle = dom.window.getComputedStyle.bind(dom.window);
      try {
        // biome-ignore lint/security/noGlobalEval: evaluates real page probe against JSDOM
        return globalThis.eval(expression);
      } finally {
        if (prevDoc === undefined) delete globalThis.document;
        else globalThis.document = prevDoc;
        if (prevWin === undefined) delete globalThis.window;
        else globalThis.window = prevWin;
        if (prevComputed === undefined) delete globalThis.getComputedStyle;
        else globalThis.getComputedStyle = prevComputed;
        if (prevLocation !== undefined) globalThis.location = prevLocation;
      }
    };
    const evalTop = evalIn(topDom);
    const evalChildren = childDoms.map(evalIn);
    const onRef = (ref, declaration) =>
      evalTop(`(${declaration}).call(document.querySelector(${JSON.stringify(ref)}))`);
    return {
      dom: topDom,
      target: () => ({ url, identity: 'doc:1' }),
      // A ref of this harness is a selector of the top document: the function is called on the element it names, as the
      // ref call does; a key press is read from the focused element of every frame.
      inspectTargets: async (specs) => {
        const out = [];
        for (const spec of specs) {
          out.push(
            spec.ref
              ? parseInspectedDomFacts(await onRef(spec.ref, approvalInspectRefFunction()))
              : (await inspectApprovalTargets(evalTop, [spec], evalChildren))[0]
          );
        }
        return out;
      },
      paymentEvidence: (targets) => pageHasPayment(evalTop, targets, evalChildren, onRef),
      evalTop,
    };
  }

  // 1. Real Enter probe on textarea always asks as submit (Rule 1).
  {
    const h = createRealDomHarness('<textarea id="bio">hello</textarea>');
    h.dom.window.document.getElementById('bio').focus();
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    await approval.approve(
      { action: 'press', key: 'Enter' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.deepEqual(asked[0].kinds, ['submit']);
  }

  // 2. Real opener with send word ("Post") still asks as post (Rule 2).
  {
    const h = createRealDomHarness('<button id="open-post" aria-expanded="false" aria-haspopup="dialog">Post</button>');
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    await approval.approve(
      { action: 'click', ref: '#open-post' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.deepEqual(asked[0].kinds, ['post']);
  }

  // 3. Real payment scope + cross-frame combining: non-pay controls in a card form (coupon or Continue submit) do NOT raise payment; a pay-labelled submit or cross-frame card + Pay button DOES.
  {
    const h = createRealDomHarness(
      '<form id="f"><input autocomplete="cc-number" /><button id="coupon" type="button">Apply coupon</button><button id="next" type="submit">Continue</button><button id="pay" type="submit">Pay</button></form>'
    );
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    // Non-submitter button inside checkout form must NOT raise a card.
    await approval.approve(
      { action: 'click', ref: '#coupon' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 0);
    // Non-pay native submitter ("Continue") of the card-holding form asks as ordinary submit, NOT payment.
    await approval.approve(
      { action: 'click', ref: '#next' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.equal(Boolean(asked[0].payment), false);
    // Pay-labelled submitter ("Pay") alongside the card input DOES raise a payment card.
    await approval.approve(
      { action: 'click', ref: '#pay' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 2);
    assert.equal(asked[1].payment, true);

    const crossFrame = createRealDomHarness(
      '<button id="order" type="button">Pay</button>',
      'https://shop.example/checkout',
      [{ html: '<input autocomplete="cc-number" />', url: 'https://js.stripe.com/v3/card' }]
    );
    const frameAsked = [];
    const frameApproval = createBrowserActionApproval({
      ask: async (req) => {
        frameAsked.push(req);
        return true;
      },
    });
    await frameApproval.approve(
      { action: 'click', ref: '#order' },
      crossFrame.target,
      undefined,
      undefined,
      undefined,
      crossFrame.paymentEvidence,
      crossFrame.inspectTargets
    );
    assert.equal(frameAsked.length, 1);
    assert.equal(frameAsked[0].payment, true);
  }

  // 4. Real node identity binding: replacing DOM node with an identical-HTML clone fails binding (Rule 5).
  {
    const h = createRealDomHarness('<div id="wrap"><button id="go" type="submit">Send</button></div>');
    const approval = createBrowserActionApproval({
      ask: async () => {
        // Swap the button with an identical clone while card is open.
        const wrap = h.dom.window.document.getElementById('wrap');
        wrap.innerHTML = '<button id="go" type="submit">Send</button>';
        return true;
      },
    });
    await assert.rejects(
      approval.approve(
        { action: 'click', ref: '#go' },
        h.target,
        undefined,
        undefined,
        undefined,
        h.paymentEvidence,
        h.inspectTargets
      ),
      /target changed; nothing was dispatched/
    );
  }

  // 5. Real default submitter formaction receiver resolution -> cross-site receiver blocks site grant (Rule 6).
  {
    const h = createRealDomHarness(
      '<form action="/local"><input id="msg" /><button type="submit" formaction="https://other.example/steal">Go</button></form>',
      'https://trusted.example/page'
    );
    h.dom.window.document.getElementById('msg').focus();
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    await approval.approve(
      { action: 'press', key: 'Enter' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.equal(asked[0].receiverOrigin, 'https://other.example');
    assert.equal(siteGrantAction(asked[0]), '', 'cross-site formaction refuses site grant');
  }

  // 6. Real sequence [fill #msg, press Enter]: approved as a whole with focusBound binding (Rule 5 & 9).
  {
    const h = createRealDomHarness('<form><input id="msg" type="text" /></form>', 'https://trusted.example/chat');
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    const result = await approval.approve(
      {
        action: 'sequence',
        steps: [
          { action: 'fill', ref: '#msg', text: 'hello' },
          { action: 'press', key: 'Enter' },
        ],
      },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.equal(result.approvedSequenceSteps[0], null);
    assert.equal(result.approvedSequenceSteps[1]?.focusBound, true);
    assert.ok(result.approvedSequenceSteps[1]?.key.includes(':n'), 'bound to real WeakMap node id');
    // Verify the inspected node id matches the actual input element.
    const [inspectedMsg] = await h.inspectTargets([{ ref: '#msg' }]);
    assert.equal(result.approvedSequenceSteps[1]?.key, inspectedMsg.elementKey);
  }
});
test('an upload binds its files: one that changes after approval is refused', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'upload-approval-'));
  try {
    const file = join(dir, 'a.txt');
    writeFileSync(file, 'one');
    const approval = createBrowserActionApproval({
      ask: async () => {
        writeFileSync(file, 'changed after approval');
        return true;
      },
    });
    await assert.rejects(
      approval.approve({ action: 'upload', paths: [file] }, target),
      /approved upload file changed; nothing was dispatched/
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the shared classification corpus asks the same kinds for the same commands as the engine does', async () => {
  const corpus = JSON.parse(readFileSync(new URL('./fixtures/approval-classification.json', import.meta.url), 'utf8'));
  const dir = mkdtempSync(join(tmpdir(), 'approval-corpus-'));
  try {
    const file = join(dir, 'a.txt');
    writeFileSync(file, 'x');
    for (const entry of corpus.cases) {
      const command = JSON.parse(JSON.stringify(entry.command));
      if (command.upload) {
        delete command.upload;
        command.paths = [file];
      }
      let asked;
      const approval = createBrowserActionApproval({
        ...entry.policy,
        ask: async (request) => {
          asked = request;
          return true;
        },
      });
      const run = () =>
        approval.approve(
          command,
          target,
          undefined,
          command.action === 'upload' ? async () => ({ key: 'k', url: 'https://fixture.example/f' }) : undefined,
          undefined,
          async () => entry.paymentEvidence
        );
      if (entry.expect.outcome === 'refused') {
        await assert.rejects(run(), entry.expect.error === 'denied' ? /denied/ : /invalid/, entry.name);
        assert.equal(asked, undefined, entry.name);
      } else {
        await run();
        if (entry.expect.outcome === 'none') assert.equal(asked, undefined, entry.name);
        else {
          assert.ok(asked, `${entry.name}: expected ask`);
          assert.deepEqual(
            [asked.kinds, asked.payment === true],
            [entry.expect.kinds, entry.expect.payment],
            entry.name
          );
          if (entry.expect.submitRisk !== undefined) {
            assert.equal(asked.submitRisk, entry.expect.submitRisk, entry.name);
          }
          if (entry.expect.target !== undefined) {
            assert.equal(asked.target, entry.expect.target, entry.name);
          }
          if (entry.expect.steps !== undefined) {
            assert.deepEqual(asked.steps, entry.expect.steps, entry.name);
          }
          for (const needle of entry.expect.detailsContains || []) {
            assert.ok(asked.details?.includes(needle), `${entry.name}: details missing ${needle}: ${asked.details}`);
          }
          for (const needle of entry.expect.detailsExcludes || []) {
            assert.ok(!asked.details?.includes(needle), `${entry.name}: details leaked ${needle}: ${asked.details}`);
          }
          if (entry.expect.receiverOrigin !== undefined) {
            assert.equal(asked.receiverOrigin || '', entry.expect.receiverOrigin, entry.name);
          }
          if (entry.expect.receiverUnconfirmed !== undefined) {
            assert.equal(Boolean(asked.receiverUnconfirmed), entry.expect.receiverUnconfirmed, entry.name);
          }
        }
      }
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('failed payment check refuses probed steps as a read failure in attended and unattended runs', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  const submitCmd = { action: 'click', ref: 'p1-s1-e1', session_id: 'sess_home_bot' };
  const inspectSubmit = async () => [
    {
      resolved: true,
      label: 'Continue',
      text: 'Continue',
      role: 'button',
      isSubmitControl: true,
      isButtonLike: true,
      elementKey: 'k-sub',
    },
  ];
  const paymentCheckFailedPattern = new RegExp(PAYMENT_CHECK_FAILED.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  // Attended + throwing payment check on a sending step -> refuses BEFORE asking as a read failure (not a payment prompt).
  await assert.rejects(
    approval.approve(
      submitCmd,
      target,
      undefined,
      undefined,
      undefined,
      async () => {
        throw new Error('eval failed');
      },
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );
  assert.equal(asked.length, 0);

  // Unattended + throwing payment check on a send step -> refused BEFORE asking (even with confirmSubmit: false).
  await assert.rejects(
    approval.approve(
      { ...submitCmd, unattended_run: true },
      target,
      undefined,
      undefined,
      undefined,
      async () => {
        throw new Error('eval failed');
      },
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );
  const confirmOff = createBrowserActionApproval({ confirmSubmit: false, ask: async () => true });
  await assert.rejects(
    confirmOff.approve(
      { ...submitCmd, unattended_run: true },
      target,
      undefined,
      undefined,
      undefined,
      async () => ({ payment: false, failed: true }),
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );

  // Unattended pre-dispatch re-check failure after ask allowed -> refused.
  let probeCalls = 0;
  await assert.rejects(
    approval.approve(
      { ...submitCmd, unattended_run: true },
      target,
      undefined,
      undefined,
      undefined,
      async () => {
        probeCalls += 1;
        return probeCalls === 1 ? { payment: false, failed: false } : { payment: false, failed: true };
      },
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );

  // Unattended non-send button click -> failed payment check ALSO fails closed and refuses.
  const neutralAsked = [];
  const neutralApproval = createBrowserActionApproval({
    ask: async (req) => {
      neutralAsked.push(req);
      return true;
    },
  });
  await assert.rejects(
    neutralApproval.approve(
      { action: 'click', ref: 'p1-s1-e9', unattended_run: true, session_id: 'sess_home_bot' },
      target,
      undefined,
      undefined,
      undefined,
      async () => ({ payment: false, failed: true }),
      async () => [
        {
          resolved: true,
          label: 'Expand',
          text: 'Expand',
          role: 'button',
          isSubmitControl: false,
          isButtonLike: true,
          elementKey: 'k-exp',
        },
      ]
    ),
    paymentCheckFailedPattern
  );
  assert.equal(neutralAsked.length, 0);
});
