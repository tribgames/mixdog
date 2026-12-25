import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

const dom = new JSDOM(
  '<!doctype html><section class="conversation"><div class="transcript" data-following="false"><div id="inline"></div></div><div id="dock"></div><div class="composer-input-row"><textarea id="composer"></textarea></div></section>',
  { url: 'https://mixdog.test/' }
);
let scrollIntoViewCalls = 0;
dom.window.Element.prototype.scrollIntoView = () => {
  scrollIntoViewCalls += 1;
};
dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
dom.window.document.hasFocus = () => true;
for (const key of [
  'window',
  'document',
  'HTMLElement',
  'HTMLInputElement',
  'HTMLTextAreaElement',
  'HTMLButtonElement',
  'Element',
  'Node',
  'navigator',
]) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    value: key === 'window' ? dom.window : dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { ApprovalPrompt } = await import('./approval-prompt.tsx');
const { focusCardWhenIdle } = await import('./question-card-keys.ts');
const { SurfaceActiveContext } = await import('./surface-activity.ts');

const promptElement = (handlers = {}) =>
  React.createElement(ApprovalPrompt, {
    title: handlers.title ?? 'Allow action?',
    requester: 'Worker',
    focus: 'primary',
    enterAllows: true,
    onDeny: handlers.onDeny,
    buttons: [
      { label: 'Deny', deny: true },
      { label: 'Allow', tone: 'primary', onClick: handlers.onAllow },
    ],
  });

const pressKey = (target, key) =>
  act(async () => {
    target.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  });

test('inline ApprovalPrompt inside a scrolled-away transcript never scrolls, blurs the empty composer, or steals focus', async () => {
  const doc = dom.window.document;
  const transcript = doc.querySelector('.transcript');
  const composer = doc.getElementById('composer');
  const host = doc.getElementById('inline');
  transcript.setAttribute('data-following', 'false');
  composer.value = '';
  scrollIntoViewCalls = 0;

  let root = createRoot(host);
  try {
    composer.focus();
    await act(async () => root.render(promptElement()));
    assert.equal(scrollIntoViewCalls, 0);
    assert.equal(doc.activeElement, composer, 'empty composer stays focused while scrolled away');
  } finally {
    await act(async () => root.unmount());
  }

  root = createRoot(host);
  try {
    composer.blur();
    assert.equal(doc.activeElement, doc.body);
    await act(async () => root.render(promptElement()));
    assert.equal(scrollIntoViewCalls, 0);
    assert.equal(doc.activeElement, doc.body, 'idle focus stays off an inline card while scrolled away');
  } finally {
    await act(async () => root.unmount());
  }
});

test('docked ApprovalPrompt and followed inline ApprovalPrompt take focus with preventScroll and never call scrollIntoView', async () => {
  const doc = dom.window.document;
  const transcript = doc.querySelector('.transcript');
  const composer = doc.getElementById('composer');
  const focusOptions = [];
  const origFocus = dom.window.HTMLElement.prototype.focus;
  dom.window.HTMLElement.prototype.focus = function focus(options) {
    if (this.matches?.('.approval-button, .approval-prompt')) focusOptions.push(options);
    return origFocus.call(this, options);
  };
  let dockRoot = createRoot(doc.getElementById('dock'));
  const inlineRoot = createRoot(doc.getElementById('inline'));
  scrollIntoViewCalls = 0;
  try {
    // Docked card still claims focus from an empty composer even while the transcript is scrolled up.
    transcript.setAttribute('data-following', 'false');
    composer.focus();
    await act(async () => dockRoot.render(promptElement()));
    assert.equal(scrollIntoViewCalls, 0);
    assert.equal(doc.activeElement?.textContent, 'Allow');
    assert.deepEqual(focusOptions.at(-1), { preventScroll: true });
    const closing = dockRoot;
    dockRoot = null;
    await act(async () => closing.unmount());
    assert.equal(doc.activeElement, composer, 'docked card returns focus to the empty composer');

    // Followed inline card also focuses without calling scrollIntoView.
    transcript.setAttribute('data-following', 'true');
    composer.focus();
    await act(async () => inlineRoot.render(promptElement()));
    assert.equal(scrollIntoViewCalls, 0);
    assert.equal(doc.activeElement?.textContent, 'Allow');
    assert.deepEqual(focusOptions.at(-1), { preventScroll: true });
  } finally {
    dom.window.HTMLElement.prototype.focus = origFocus;
    if (dockRoot) await act(async () => dockRoot.unmount());
    await act(async () => inlineRoot.unmount());
  }
});

// One skew for the whole file: a decision stamps the shared settle clock, so a test starting from no skew would still
// sit inside the window an earlier test's skewed decision opened.
let skew = 0;
const settleClock = (t) => {
  const realNow = Date.now;
  Date.now = () => realNow() + skew;
  t.after(() => {
    Date.now = realNow;
  });
  return () =>
    act(async () => {
      skew += 450;
    });
};

test('scrolled-away inline ApprovalPrompt ignores Enter/Escape from body until clicked or Tab-focused, while docked and followed cards accept Enter', async (t) => {
  const doc = dom.window.document;
  const transcript = doc.querySelector('.transcript');
  const composer = doc.getElementById('composer');
  const settle = settleClock(t);

  // 1. Mounted scrolled away: disarmed past settle, stays disarmed after scrolling back down until deliberate click/Tab.
  let allowed = 0;
  let denied = 0;
  transcript.setAttribute('data-following', 'false');
  composer.blur();
  let root = createRoot(doc.getElementById('inline'));
  try {
    await act(async () => root.render(promptElement({ onAllow: () => (allowed += 1), onDeny: () => (denied += 1) })));
    await settle();
    await pressKey(doc.body, 'Enter');
    await pressKey(doc.body, 'Escape');
    assert.equal(allowed, 0, 'off-screen inline card rejects Enter from body');
    assert.equal(denied, 0, 'off-screen inline card rejects Escape from body');

    // Scrolling back to the tail alone does not arm a card that arrived while scrolled away.
    transcript.setAttribute('data-following', 'true');
    await pressKey(doc.body, 'Enter');
    assert.equal(allowed, 0, 'card stays disarmed until deliberate pointer press or Tab');

    // Deliberate click (pointerdown + focus) re-arms and accepts Enter even while scrolled away.
    transcript.setAttribute('data-following', 'false');
    const card = doc.querySelector('#inline .approval-prompt');
    await act(async () => {
      card.dispatchEvent(new dom.window.Event('pointerdown', { bubbles: true }));
      card.focus();
    });
    await pressKey(card, 'Enter');
    assert.equal(allowed, 1, 'deliberate pointer press and focus arms the card');
  } finally {
    await act(async () => root.unmount());
  }

  // 2. Deliberate Tab focus into a scrolled-away inline card re-arms it.
  allowed = 0;
  transcript.setAttribute('data-following', 'false');
  composer.blur();
  root = createRoot(doc.getElementById('inline'));
  try {
    await act(async () => root.render(promptElement({ onAllow: () => (allowed += 1) })));
    await settle();
    await pressKey(doc.body, 'Enter');
    assert.equal(allowed, 0);
    const card = doc.querySelector('#inline .approval-prompt');
    await pressKey(doc.body, 'Tab');
    await act(async () => card.focus());
    await pressKey(card, 'Enter');
    assert.equal(allowed, 1, 'Tab focus into the card re-arms Enter');
  } finally {
    await act(async () => root.unmount());
  }

  // 3. Docked card outside .transcript accepts Enter even while .transcript is scrolled away and an inline card mounts later.
  let dockAllowed = 0;
  let inlineAllowed = 0;
  transcript.setAttribute('data-following', 'false');
  composer.blur();
  const dockRoot = createRoot(doc.getElementById('dock'));
  const inlineRoot = createRoot(doc.getElementById('inline'));
  try {
    await act(async () => dockRoot.render(promptElement({ title: 'Docked', onAllow: () => (dockAllowed += 1) })));
    await act(async () => inlineRoot.render(promptElement({ title: 'Inline', onAllow: () => (inlineAllowed += 1) })));
    doc.activeElement?.blur();
    await settle();
    await pressKey(doc.body, 'Enter');
    assert.equal(dockAllowed, 1, 'visible docked card accepts Enter and is not shadowed by an off-screen inline card');
    assert.equal(inlineAllowed, 0);

    // Back at the tail the inline card is the newest card in sight: it owns the keys, and while disarmed it answers none.
    transcript.setAttribute('data-following', 'true');
    await settle();
    await pressKey(doc.body, 'Enter');
    assert.equal(dockAllowed, 1, 'the older docked card does not answer once the newer inline card is in sight');
    assert.equal(inlineAllowed, 0, 'the disarmed inline card ignores Enter from body');
  } finally {
    await act(async () => inlineRoot.unmount());
    await act(async () => dockRoot.unmount());
  }

  // 4. Inline card mounted while following accepts Enter from body once settled.
  allowed = 0;
  transcript.setAttribute('data-following', 'true');
  composer.blur();
  root = createRoot(doc.getElementById('inline'));
  try {
    await act(async () => root.render(promptElement({ onAllow: () => (allowed += 1) })));
    doc.activeElement?.blur();
    await settle();
    await pressKey(doc.body, 'Enter');
    assert.equal(allowed, 1, 'followed inline card accepts Enter');
  } finally {
    await act(async () => root.unmount());
  }

  // 5. A newer docked card disarmed because the user was typing still shields an older armed inline card.
  let olderInlineAllowed = 0;
  let olderInlineDenied = 0;
  let typingDockAllowed = 0;
  let typingDockDenied = 0;
  transcript.setAttribute('data-following', 'true');
  composer.value = '';
  composer.blur();
  const olderInlineRoot = createRoot(doc.getElementById('inline'));
  const typingDockRoot = createRoot(doc.getElementById('dock'));
  try {
    await act(async () =>
      olderInlineRoot.render(
        promptElement({
          title: 'Older inline',
          onAllow: () => (olderInlineAllowed += 1),
          onDeny: () => (olderInlineDenied += 1),
        })
      )
    );
    composer.value = 'draft in progress';
    composer.focus();
    await act(async () =>
      typingDockRoot.render(
        promptElement({
          title: 'Typing dock',
          onAllow: () => (typingDockAllowed += 1),
          onDeny: () => (typingDockDenied += 1),
        })
      )
    );
    doc.activeElement?.blur();
    await settle();
    await pressKey(doc.body, 'Enter');
    await pressKey(doc.body, 'Escape');
    assert.equal(
      olderInlineAllowed,
      0,
      'typing-disarmed dock blocks stray Enter from reaching older armed inline card'
    );
    assert.equal(
      olderInlineDenied,
      0,
      'typing-disarmed dock blocks stray Escape from reaching older armed inline card'
    );
    assert.equal(typingDockAllowed, 0, 'typing-disarmed dock ignores stray Enter');
    assert.equal(typingDockDenied, 0, 'typing-disarmed dock ignores stray Escape');
  } finally {
    composer.value = '';
    await act(async () => typingDockRoot.unmount());
    await act(async () => olderInlineRoot.unmount());
  }
});

const withRect = (element, top, bottom) => {
  element.getBoundingClientRect = () => ({ top, bottom, height: bottom - top, left: 0, right: 100, width: 100 });
  return () => delete element.getBoundingClientRect;
};

test('with two inline cards, the newer one that arrived while scrolled away owns Enter/Escape once back at the tail', async (t) => {
  const doc = dom.window.document;
  const transcript = doc.querySelector('.transcript');
  const settle = settleClock(t);
  const newerHost = doc.createElement('div');
  transcript.append(newerHost);
  const counts = { olderAllowed: 0, olderDenied: 0, newerAllowed: 0, newerDenied: 0 };
  transcript.setAttribute('data-following', 'true');
  doc.getElementById('composer').blur();
  const olderRoot = createRoot(doc.getElementById('inline'));
  const newerRoot = createRoot(newerHost);
  try {
    await act(async () =>
      olderRoot.render(
        promptElement({
          title: 'Older',
          onAllow: () => (counts.olderAllowed += 1),
          onDeny: () => (counts.olderDenied += 1),
        })
      )
    );
    doc.activeElement?.blur();
    transcript.setAttribute('data-following', 'false');
    await act(async () =>
      newerRoot.render(
        promptElement({
          title: 'Newer',
          onAllow: () => (counts.newerAllowed += 1),
          onDeny: () => (counts.newerDenied += 1),
        })
      )
    );
    transcript.setAttribute('data-following', 'true');
    await settle();
    await pressKey(doc.body, 'Enter');
    await pressKey(doc.body, 'Escape');
    assert.deepEqual(
      counts,
      { olderAllowed: 0, olderDenied: 0, newerAllowed: 0, newerDenied: 0 },
      'keys from body reach neither the older card nor the disarmed newer one'
    );

    const newer = newerHost.querySelector('.approval-prompt');
    await act(async () => {
      newer.dispatchEvent(new dom.window.Event('pointerdown', { bubbles: true }));
      newer.focus();
    });
    newer.blur();
    await pressKey(doc.body, 'Enter');
    assert.deepEqual(counts, { olderAllowed: 0, olderDenied: 0, newerAllowed: 1, newerDenied: 0 });
  } finally {
    await act(async () => newerRoot.unmount());
    await act(async () => olderRoot.unmount());
    newerHost.remove();
  }
});

test('an armed inline card still fully in sight after a small scroll up answers Enter/Escape; one pushed out of sight does not', async (t) => {
  const doc = dom.window.document;
  const transcript = doc.querySelector('.transcript');
  const settle = settleClock(t);
  let allowed = 0;
  let denied = 0;
  transcript.setAttribute('data-following', 'true');
  doc.getElementById('composer').blur();
  const root = createRoot(doc.getElementById('inline'));
  const restoreView = withRect(transcript, 0, 600);
  try {
    await act(async () => root.render(promptElement({ onAllow: () => (allowed += 1), onDeny: () => (denied += 1) })));
    const card = doc.querySelector('#inline .approval-prompt');
    const restoreCard = withRect(card, 300, 500);
    try {
      doc.activeElement?.blur();
      transcript.setAttribute('data-following', 'false');
      await settle();
      await pressKey(doc.body, 'Enter');
      assert.equal(allowed, 1, 'a fully visible card answers Enter after a small scroll up');
      await settle();
      await pressKey(doc.body, 'Escape');
      assert.equal(denied, 1, 'a fully visible card answers Escape after a small scroll up');

      withRect(card, 500, 700);
      await pressKey(doc.body, 'Enter');
      assert.equal(allowed, 1, 'a card partly below the viewport ignores Enter from body');

      withRect(card, 300, 500);
      transcript.style.setProperty('--transcript-dock-inset', '150px');
      await pressKey(doc.body, 'Enter');
      assert.equal(allowed, 1, 'a card partly under the composer dock ignores Enter from body');
    } finally {
      transcript.style.removeProperty('--transcript-dock-inset');
      restoreCard();
    }
  } finally {
    restoreView();
    await act(async () => root.unmount());
  }
});

test('a card whose conversation is put in front takes no key pressed on the way there', async (t) => {
  const doc = dom.window.document;
  const settle = settleClock(t);
  let allowed = 0;
  const root = createRoot(doc.getElementById('dock'));
  const render = (front) =>
    act(async () =>
      root.render(
        React.createElement(
          SurfaceActiveContext.Provider,
          { value: front },
          promptElement({
            onAllow: () => {
              allowed += 1;
            },
          })
        )
      )
    );
  try {
    await render(false);
    await settle();
    await render(true);
    await pressKey(doc.body, 'Enter');
    assert.equal(allowed, 0);
    await settle();
    await pressKey(doc.body, 'Enter');
    assert.equal(allowed, 1);
  } finally {
    await act(async () => root.unmount());
  }
});
test('focusCardWhenIdle never calls scrollIntoView, skips scrolled-away transcripts, and preserves composer focus', () => {
  const doc = dom.window.document;
  const transcript = doc.querySelector('.transcript');
  const composer = doc.getElementById('composer');
  const card = doc.createElement('article');
  card.tabIndex = -1;
  doc.getElementById('inline').append(card);
  const focusOptions = [];
  const origFocus = card.focus.bind(card);
  card.focus = (options) => {
    focusOptions.push(options);
    return origFocus(options);
  };
  scrollIntoViewCalls = 0;
  try {
    transcript.setAttribute('data-following', 'false');
    composer.blur();
    focusCardWhenIdle(card);
    assert.equal(doc.activeElement, doc.body, 'scrolled-away card does not steal idle focus');
    assert.equal(focusOptions.length, 0);
    assert.equal(scrollIntoViewCalls, 0);

    transcript.setAttribute('data-following', 'true');
    composer.focus();
    focusCardWhenIdle(card);
    assert.equal(doc.activeElement, composer);
    assert.equal(focusOptions.length, 0);
    assert.equal(scrollIntoViewCalls, 0);

    composer.blur();
    focusCardWhenIdle(card);
    assert.equal(doc.activeElement, card);
    assert.deepEqual(focusOptions, [{ preventScroll: true }]);
    assert.equal(scrollIntoViewCalls, 0);
  } finally {
    card.remove();
  }
});
