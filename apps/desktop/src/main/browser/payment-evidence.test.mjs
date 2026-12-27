import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { createBrowserActionApproval } from './action-approval.ts';
import { decideBrowserApproval, requestBrowserApproval, setBrowserApprovalHooks } from './approval-dialog.ts';
import { paymentEvidenceExpression, paymentEvidenceRefFunction } from './payment-evidence.ts';

/** Runs `read` with `html` as the page; every element takes up 200x40 unless `boxes` gives its own geometry. */
function inDom(html, read, boxes = new Map()) {
  const dom = new JSDOM(html, { url: 'https://shop.example/cart' });
  dom.window.Element.prototype.getBoundingClientRect = function () {
    for (const [selector, rect] of boxes.entries()) {
      if (this.matches(selector)) return rect;
    }
    return { width: 200, height: 40, top: 0, left: 0, right: 200, bottom: 40 };
  };
  const previous = { document: globalThis.document, window: globalThis.window };
  globalThis.document = dom.window.document;
  globalThis.window = dom.window;
  try {
    return read(dom.window.document);
  } finally {
    for (const [name, value] of Object.entries(previous)) {
      if (value === undefined) delete globalThis[name];
      else globalThis[name] = value;
    }
  }
}

/** The probe of the control `selector` names, as the ref call reads it. */
function ofControl(html, selector, boxes, implicitSubmit = false) {
  return inDom(
    html,
    (document) => {
      // biome-ignore lint/security/noGlobalEval: the function under test is page-side source text, run as the page would
      const probe = (0, eval)(`(${paymentEvidenceRefFunction(implicitSubmit)})`);
      return probe.call(document.querySelector(selector));
    },
    boxes
  );
}

/** The probe of a frame: its card evidence, and with `focused` the control that holds focus. */
function ofFrame(html, focused = false, boxes, implicitSubmit = true) {
  // biome-ignore lint/security/noGlobalEval: the expression under test is page-side source text, run as the page would
  return inDom(html, () => (0, eval)(paymentEvidenceExpression(focused, implicitSubmit)), boxes);
}

test('visible card fields and rendered processor frames are card evidence; hidden card inputs and other frames are none', () => {
  const card = (html, boxes) => ofFrame(html, false, boxes).pageCardEvidence;
  assert.equal(card('<input autocomplete="cc-number">'), true);
  assert.equal(card('<input autocomplete="section-pay cc-csc">'), true);
  assert.equal(card('<input name="card-number">'), true);
  assert.equal(card('<input id="CVC">'), true);
  // Hidden card inputs are NOT payment evidence (type="hidden", hidden attr, display:none, visibility:hidden, 0x0).
  assert.equal(card('<input type="hidden" autocomplete="cc-number">'), false);
  assert.equal(card('<div hidden><input autocomplete="cc-number"></div>'), false);
  assert.equal(card('<input autocomplete="cc-number" style="display:none">'), false);
  assert.equal(card('<input autocomplete="cc-number" style="visibility:hidden">'), false);
  assert.equal(card('<input id="c" autocomplete="cc-number">', new Map([['#c', { width: 0, height: 0 }]])), false);
  for (const src of [
    'https://js.stripe.com/v3/elements-inner.html',
    'https://www.paypal.com/smart/buttons',
    'https://assets.braintreegateway.com/x',
    'https://checkoutshopper-live.adyen.com/x',
  ]) {
    assert.equal(card(`<iframe src="${src}"></iframe>`), true, src);
  }
  assert.equal(card('<input name="email" autocomplete="email"><input name="comment">'), false);
  assert.equal(
    card(
      '<iframe src="https://www.youtube.com/embed/x"></iframe><iframe src="https://evil.example/js.stripe.com"></iframe>'
    ),
    false
  );
});

test('a processor frame that takes up no space is no card evidence, whatever its name or attributes', () => {
  const background =
    '<form><button id="go">Publish</button></form><iframe id="bg" src="https://js.stripe.com/v3/m-outer.html"></iframe>';
  const noBox = new Map([['#bg', { width: 0, height: 0 }]]);
  assert.equal(ofFrame(background, false, noBox).pageCardEvidence, false);
  assert.equal(ofControl(background, '#go', noBox).payment, false);
  // The same frame rendered is evidence, even marked aria-hidden or named like a background frame.
  const shown = background.replace('id="bg"', 'id="bg" aria-hidden="true" name="__privateStripeController1"');
  assert.equal(ofFrame(shown).pageCardEvidence, true);
  // A non-pay button in another form is NOT a payment even when a processor frame is rendered elsewhere.
  assert.equal(ofControl(shown, '#go').payment, false);
});

test('a card field is known by its name or id anywhere in it, split across both too', () => {
  const card = (html) => ofFrame(html).pageCardEvidence;
  for (const field of [
    'name="cardcvv"',
    'id="CVVcode"',
    'name="cvv2code"',
    'name="cc" id="num"',
    'name="card" id="Exp-Month"',
  ]) {
    assert.equal(card(`<input ${field}>`), true, field);
  }
});

test('only order-confirming or pay-labelled controls with card evidence are payment; non-pay submits in a card form, coupon, shipping, cancel, edit address and hidden card inputs are not', () => {
  const checkoutForm = `
    <form id="tags"><input id="tag"><button id="save" type="submit">Save</button><button id="help" type="button">Help</button></form>
    <form id="checkout">
      <input autocomplete="cc-number">
      <button id="coupon" type="button">Apply coupon</button>
      <button id="coupon-submit" type="submit">Apply coupon</button>
      <button id="shipping-submit" type="submit">Update shipping</button>
      <button id="review-submit" type="submit">Continue to review</button>
      <a id="edit-addr" href="/address">Edit address</a>
      <button id="cancel" type="reset">Cancel</button>
      <button id="continue" type="submit">Continue</button>
      <button id="default-btn">Confirm</button>
      <button id="pay-submit" type="submit">Pay</button>
      <button id="pay" type="button">Pay $50</button>
    </form>`;
  assert.deepEqual(ofControl(checkoutForm, '#continue').resolved, [{ index: 0, commitLabel: false, payLabel: false }]);
  assert.equal(
    ofControl(checkoutForm, '#continue').payment,
    false,
    'non-pay native submitter inside card form is not payment'
  );
  assert.equal(
    ofControl(checkoutForm, '#default-btn').payment,
    false,
    'generic Confirm submitter inside card form is not payment'
  );
  assert.equal(
    ofControl(checkoutForm, '#coupon-submit').payment,
    false,
    'Apply coupon submit inside card form is not payment'
  );
  assert.equal(
    ofControl(checkoutForm, '#shipping-submit').payment,
    false,
    'Update shipping submit inside card form is not payment'
  );
  assert.equal(
    ofControl(checkoutForm, '#review-submit').payment,
    false,
    'Continue to review submit inside card form is not payment'
  );
  assert.equal(ofControl(checkoutForm, '#pay-submit').payment, true, 'Pay submitter beside card evidence is payment');
  assert.equal(ofControl(checkoutForm, '#pay').payment, true, 'pay-labelled control beside card evidence is payment');
  // Non-submitter controls inside the checkout form must NOT raise a payment card.
  assert.equal(ofControl(checkoutForm, '#coupon').payment, false, 'Apply coupon is not payment');
  assert.equal(ofControl(checkoutForm, '#edit-addr').payment, false, 'Edit address is not payment');
  assert.equal(ofControl(checkoutForm, '#cancel').payment, false, 'Cancel is not payment');
  // Card evidence elsewhere on the page does not make unrelated controls a payment.
  assert.equal(ofControl(checkoutForm, '#save').payment, false);
  assert.equal(ofControl(checkoutForm, '#help').payment, false);
  // A dialog holding a processor iframe: generic non-submitter "Continue" is NOT payment, pay-labelled control IS.
  const dialog = `
    <div role="dialog">
      <iframe src="https://js.stripe.com/v3/elements-inner-payment.html"></iframe>
      <button id="go" type="button">Continue</button>
      <button id="dialog-pay" type="button">Pay now</button>
    </div>`;
  assert.equal(ofControl(dialog, '#go').payment, false);
  assert.equal(ofControl(dialog, '#dialog-pay').payment, true);
  // Hidden card input in the checkout form is NOT evidence for a generic submitter or bare card-page pay label.
  const hiddenCard = `
    <form id="h">
      <input type="hidden" autocomplete="cc-number">
      <div hidden><input autocomplete="cc-csc"></div>
      <button id="h-submit" type="submit">Continue</button>
      <button id="h-pay" type="button">Pay</button>
    </form>`;
  assert.equal(ofControl(hiddenCard, '#h-submit').payment, false);
  assert.equal(ofControl(hiddenCard, '#h-pay').payment, false);
  // Narrow order-commit labels ask as payment even with no visible card evidence; ordinary Search/Next submits do not.
  assert.equal(ofControl('<button id="order">Place your order</button>', '#order').payment, true);
  assert.equal(ofControl('<form><input name="q"><button id="go">Search</button></form>', '#go').payment, false);
  assert.equal(ofControl('<form><button id="next" type="submit">Next</button></form>', '#next').payment, false);
});

test('order-commit controls ask as payment without card evidence while checkout-entry controls beside PayPal/Stripe frames do not', async () => {
  // Saved-card checkout with NO card fields and NO processor frames.
  const savedCardHtml = `
    <form id="saved-en">
      <input id="delivery-note" name="note">
      <button id="native-place" type="submit">Place your order</button>
      <button id="spa-place" type="button">Place your order</button>
      <button id="spa-complete-purchase" type="button">Complete purchase</button>
      <button id="spa-complete-payment" type="button">Complete payment</button>
      <button id="spa-pay-usd" type="button">Pay $49.99</button>
      <button id="spa-pay-nzd" type="button">Pay NZD 49.00</button>
      <button id="spa-pay-bare" type="button">Pay 10.00</button>
      <button id="spa-pay-krw" type="button">Pay 10,000원</button>
      <button id="spa-confirm-pay" type="button">Confirm &amp; pay</button>
      <button id="spa-checkout-pay" type="button">Checkout and pay $25</button>
    </form>
    <form id="saved-kr">
      <button id="native-kr-pay" type="submit">결제하기</button>
      <button id="spa-kr-pay" type="button">결제하기</button>
      <button id="spa-kr-order" type="button">주문하기</button>
      <button id="spa-kr-now" type="button">바로 결제</button>
      <button id="spa-kr-cart-pay" type="button">장바구니 결제하기</button>
      <button id="spa-kr-amount" type="button">29,900원 결제</button>
      <button id="spa-kr-confirm" type="button">구매 확정</button>
    </form>
    <p id="prose">Click Place your order when ready.</p>
    <a id="faq-link" href="/help/order">How to place your order</a>
    <a id="link-place" href="/order/confirm">Place your order</a>
    <button id="tab-pay" type="button" role="tab">Pay now</button>
    <button id="spa-pay-whole" type="button">Pay 50</button>
    <button id="spa-pay-comma" type="button">Pay 49,99</button>
    <button id="reminder" type="button">Send payment reminder</button>
    <button id="feedback" type="button">Submit order feedback</button>`;

  for (const id of [
    '#native-place',
    '#spa-place',
    '#spa-complete-purchase',
    '#spa-complete-payment',
    '#spa-pay-usd',
    '#spa-pay-nzd',
    '#spa-pay-bare',
    '#spa-pay-krw',
    '#spa-confirm-pay',
    '#spa-checkout-pay',
    '#native-kr-pay',
    '#spa-kr-pay',
    '#spa-kr-order',
    '#spa-kr-now',
    '#spa-kr-cart-pay',
    '#spa-kr-amount',
  ]) {
    const res = ofControl(savedCardHtml, id);
    assert.equal(res.pageCardEvidence, false, id);
    assert.equal(res.resolved[0]?.commitLabel, true, id);
    assert.equal(res.payment, true, `${id} must count as payment without card evidence`);
  }
  // Completion/status wording ("구매 확정") is not a payment attempt.
  assert.equal(ofControl(savedCardHtml, '#spa-kr-confirm').payment, false);
  // Plain prose and navigating help links are not activatable order-commit controls.
  assert.equal(ofControl(savedCardHtml, '#prose').payment, false);
  assert.equal(ofControl(savedCardHtml, '#faq-link').payment, false);
  // A link whose own label is the order-confirming wording, and amounts without a currency or with a decimal comma.
  for (const id of ['#link-place', '#spa-pay-whole', '#spa-pay-comma'])
    assert.equal(ofControl(savedCardHtml, id).payment, true, id);
  // A payment-method tab and buttons that only mention an order or a payment place nothing.
  for (const id of ['#tab-pay', '#reminder', '#feedback'])
    assert.equal(ofControl(savedCardHtml, id).payment, false, id);

  // Enter in a field inside a saved-card form activates its default "Place your order" submitter -> payment; Space does not.
  const focusedOn = (html, selector, implicitSubmit) =>
    inDom(html, (document) => {
      document.querySelector(selector)?.focus();
      // biome-ignore lint/security/noGlobalEval: page-side source under test
      return (0, eval)(paymentEvidenceExpression(true, implicitSubmit));
    });
  assert.equal(focusedOn(savedCardHtml, '#delivery-note', true).payment, true, 'Enter submits saved-card form');
  assert.equal(focusedOn(savedCardHtml, '#delivery-note', false).payment, false, 'Space in text input does not submit');
  assert.equal(focusedOn(savedCardHtml, '#spa-kr-pay', false).payment, true, 'Space activates focused 결제하기 button');

  // Cart / product page with rendered PayPal and Stripe frames (both outside and inside the cart form).
  const cartHtml = `
    <form id="cart-form" action="/cart" method="post">
      <button id="checkout-submit" type="submit">Check out</button>
      <button id="checkout-btn" type="button">Check out</button>
      <button id="proceed-checkout" type="button">Proceed to checkout</button>
      <button id="buy-now" type="button">Buy now</button>
      <button id="kr-cart" type="button">장바구니</button>
      <button id="kr-order-sheet" type="button">주문서 작성</button>
      <button id="kr-go-pay" type="button">결제하러 가기</button>
      <iframe id="paypal-in-form" src="https://www.paypal.com/smart/buttons"></iframe>
    </form>
    <iframe id="stripe-outside" src="https://js.stripe.com/v3/elements-inner.html"></iframe>
    <button id="card-page-pay" type="button">Pay</button>`;

  assert.equal(ofFrame(cartHtml, false).pageCardEvidence, true);
  for (const id of [
    '#checkout-submit',
    '#checkout-btn',
    '#proceed-checkout',
    '#buy-now',
    '#kr-cart',
    '#kr-order-sheet',
    '#kr-go-pay',
  ]) {
    const res = ofControl(cartHtml, id);
    assert.equal(res.payment, false, `${id} beside PayPal/Stripe frame must not count as payment`);
  }
  assert.equal(
    ofControl(cartHtml, '#card-page-pay').payment,
    true,
    'explicit Pay control beside Stripe frame still counts as payment'
  );

  // End-to-end host approval check: saved-card native submit & SPA button ask as payment in bot and Lead sessions alike;
  // "Check out" beside PayPal and "Search"/"Next" submits do not ask.
  setBrowserApprovalHooks({
    resolveRequester: async () => ({ name: 'marketer' }),
    isBlocked: async () => false,
    standingAllow: async () => false,
    allowsAllActions: async () => false,
  });
  const runEndToEnd = async (html, selector, domFacts, sessionId, unattended = false) => {
    const cards = [];
    const window = new EventEmitter();
    const contents = new EventEmitter();
    Object.assign(contents, {
      isDestroyed: () => false,
      send: (channel, payload) => {
        if (channel === 'mixdog:browser-approval' && payload?.action) {
          cards.push(payload);
          setImmediate(() => decideBrowserApproval(contents, payload.id, 'deny'));
        }
      },
    });
    Object.assign(window, { contents, isDestroyed: () => false, isFocused: () => true, webContents: contents });
    const approval = createBrowserActionApproval({
      ask: (request, signal) => requestBrowserApproval(window, request, signal),
    });
    const probeFor = async () => {
      const res = ofControl(html, selector);
      return { payment: res.payment, failed: false };
    };
    let error = null;
    try {
      await approval.approve(
        {
          action: 'click',
          ref: 'p1-s1-e1',
          session_id: sessionId,
          ...(unattended ? { unattended_run: true, unattended_agent: 'marketer' } : {}),
        },
        () => ({ url: 'https://shop.example/checkout', identity: 'doc1' }),
        undefined,
        undefined,
        undefined,
        probeFor,
        async () => [domFacts]
      );
    } catch (err) {
      error = err;
    }
    return { cards, error };
  };

  for (const [id, label, isSubmitControl] of [
    ['#native-place', 'Place your order', true],
    ['#spa-place', 'Place your order', false],
    ['#native-kr-pay', '결제하기', true],
    ['#spa-kr-pay', '결제하기', false],
  ]) {
    const facts = {
      resolved: true,
      role: 'button',
      label,
      text: label,
      isSubmitControl,
      isButtonLike: true,
      elementKey: `k:${id}`,
    };
    for (const sid of ['sess_home_marketer', 'sess_lead_1']) {
      const { cards } = await runEndToEnd(savedCardHtml, id, facts, sid);
      assert.equal(cards.length, 1, `${id} in ${sid} must ask`);
      assert.equal(cards[0].payment, true, `${id} in ${sid} must ask as payment`);
      assert.equal(cards[0].remember, null, `${id} in ${sid} payment card must not be rememberable`);
    }
    const { cards, error } = await runEndToEnd(savedCardHtml, id, facts, 'sess_run_1', true);
    assert.equal(cards.length, 0, `${id} unattended must refuse before asking`);
    assert.match(String(error?.message || ''), /payment/i, `${id} unattended must refuse as payment`);
  }

  // "Check out" (both SPA button and cart submit) beside PayPal button does not ask.
  for (const [id, isSubmitControl] of [
    ['#checkout-btn', false],
    ['#checkout-submit', true],
  ]) {
    const facts = {
      resolved: true,
      role: 'button',
      label: 'Check out',
      text: 'Check out',
      isSubmitControl,
      isButtonLike: true,
      elementKey: `k:${id}`,
    };
    for (const sid of ['sess_home_marketer', 'sess_lead_1']) {
      const { cards, error } = await runEndToEnd(cartHtml, id, facts, sid);
      assert.equal(error, null);
      assert.equal(cards.length, 0, `${id} beside PayPal in ${sid} must not ask`);
    }
  }

  // "Search" and "Next" native submits do not ask.
  const ordinaryHtml =
    '<form><input name="q"><button id="search" type="submit">Search</button></form><form><button id="next" type="submit">Next</button></form>';
  for (const [id, label] of [
    ['#search', 'Search'],
    ['#next', 'Next'],
  ]) {
    const facts = {
      resolved: true,
      role: 'button',
      label,
      text: label,
      isSubmitControl: true,
      isButtonLike: true,
      elementKey: `k:${id}`,
    };
    for (const sid of ['sess_home_marketer', 'sess_lead_1']) {
      const { cards, error } = await runEndToEnd(ordinaryHtml, id, facts, sid);
      assert.equal(error, null);
      assert.equal(cards.length, 0, `${label} submit in ${sid} must not ask`);
    }
  }
  setBrowserApprovalHooks({});
});

test('card input associated via HTML form attribute provides page card evidence for pay controls without turning non-pay submits into payment', () => {
  const html = `
    <form id="checkout">
      <button id="submit-inside" type="submit">Continue</button>
      <button id="coupon-inside" type="button">Apply coupon</button>
      <button id="pay-inside" type="submit">Pay</button>
    </form>
    <div id="outside">
      <input id="ext-card" autocomplete="cc-number" form="checkout">
      <button id="submit-outside" type="submit" form="checkout">Complete</button>
      <button id="pay-outside" type="submit" form="checkout">Pay</button>
    </div>
    <form id="other">
      <input id="rebound-card" autocomplete="cc-csc" form="checkout">
      <button id="other-submit" type="submit">Save notes</button>
    </form>`;
  assert.equal(ofControl(html, '#submit-inside').payment, false, 'non-pay submit inside form is not payment');
  assert.equal(ofControl(html, '#submit-outside').payment, false, 'non-pay external submit with form= is not payment');
  assert.equal(
    ofControl(html, '#pay-inside').payment,
    true,
    'Pay submitter beside form-associated card input is payment'
  );
  assert.equal(ofControl(html, '#pay-outside').payment, true, 'external Pay submitter beside card input is payment');
  assert.equal(ofControl(html, '#coupon-inside').payment, false, 'non-submitter inside form still false');
  assert.equal(ofControl(html, '#other-submit').payment, false, 'unrelated Save notes submit is not payment');
});

test('Enter checks the form default submitter while Space activates only the focused control as a click', () => {
  const focusedOn = (html, selector, implicitSubmit = true) =>
    inDom(html, (document) => {
      document.querySelector(selector)?.focus();
      // biome-ignore lint/security/noGlobalEval: the expression under test is page-side source text, run as the page would
      return (0, eval)(paymentEvidenceExpression(true, implicitSubmit));
    });
  const reviewCheckout = `
    <form>
      <input id="card" autocomplete="cc-number">
      <button id="submit" type="submit">Continue to review</button>
      <button id="pay" type="button">Pay $50</button>
      <button id="coupon" type="button">Apply coupon</button>
    </form>
    <input id="search">`;
  // Enter on a card input whose default submitter is non-pay ("Continue to review") -> NOT payment.
  assert.equal(focusedOn(reviewCheckout, '#card', true).payment, false);
  // Space on a card input does NOT activate a button or submit the form -> not payment.
  assert.equal(focusedOn(reviewCheckout, '#card', false).payment, false);
  // Space on a non-pay submit button inside a card form -> NOT payment; Space on a pay button -> payment.
  assert.equal(focusedOn(reviewCheckout, '#submit', false).payment, false);
  assert.equal(focusedOn(reviewCheckout, '#pay', false).payment, true);
  // Space on a focused non-submitter non-pay button inside the card form -> not payment.
  assert.equal(focusedOn(reviewCheckout, '#coupon', false).payment, false);
  assert.equal(focusedOn(reviewCheckout, '#search', true).payment, false);

  const payCheckout = `
    <form>
      <input id="card" autocomplete="cc-number">
      <button id="pay-submit" type="submit">Pay</button>
    </form>`;
  // Enter on a card input whose default submitter is "Pay" -> payment (payLabel && pageCardEvidence).
  assert.equal(focusedOn(payCheckout, '#card', true).payment, true);
  assert.equal(focusedOn(payCheckout, '#card', false).payment, false);
  assert.equal(focusedOn(payCheckout, '#pay-submit', false).payment, true);

  assert.equal(focusedOn('<input id="search">', '#search', true).payment, false);
  assert.deepEqual(ofFrame('<p>text</p>', true).resolved.length, 1, 'the body holds focus when nothing else does');
});

test('shared paymentLabelCases corpus matches live payment-evidence.js DOM evaluation', () => {
  const corpus = JSON.parse(readFileSync(new URL('./fixtures/approval-classification.json', import.meta.url), 'utf8'));
  assert.ok(Array.isArray(corpus.paymentLabelCases) && corpus.paymentLabelCases.length >= 20);
  const esc = (s) =>
    String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
  for (const entry of corpus.paymentLabelCases) {
    const tag = entry.tag || 'button';
    const roleAttr = entry.role ? ` role="${esc(entry.role)}"` : '';
    const typeAttr = tag === 'button' ? ` type="${entry.submit ? 'submit' : 'button'}"` : '';
    const control = `<${tag} id="target"${typeAttr}${roleAttr}>${esc(entry.label)}</${tag}>`;
    const cardInput = entry.sameFormCard ? '<input autocomplete="cc-number">' : '';
    const pageFrame = entry.pageCard ? '<iframe src="https://js.stripe.com/v3/elements-inner.html"></iframe>' : '';
    const html =
      entry.submit || entry.sameFormCard ? `<form>${cardInput}${control}</form>${pageFrame}` : `${control}${pageFrame}`;
    const res = ofControl(html, '#target');
    assert.equal(Boolean(res.resolved[0]?.commitLabel), entry.expectCommitLabel, `${entry.name}: commitLabel`);
    assert.equal(res.payment, entry.expectPayment, `${entry.name}: payment`);
  }
});
