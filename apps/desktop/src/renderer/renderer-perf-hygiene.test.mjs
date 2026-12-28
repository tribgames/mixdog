import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import postcss from 'postcss';
import React, { act, useRef } from 'react';
import { compounds, splitTopLevel } from '../../scripts/css-subject-buckets.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { mirrorTextareaBox, useComposerSkillHighlight } from './composer-skill-mentions.tsx';

const rendererDir = path.dirname(fileURLToPath(import.meta.url));

test('mirrorTextareaBox reads geometry before style writes and caches static computed styles across keystrokes', async (t) => {
  const { window, document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'HTMLTextAreaElement', 'HTMLDivElement', 'MutationObserver'],
  });

  const events = [];
  const source = document.createElement('textarea');
  const layer = document.createElement('div');
  document.body.append(source, layer);

  const dims = { offsetWidth: 320, clientWidth: 304, offsetLeft: 12, offsetTop: 8, offsetHeight: 64, scrollTop: 0 };
  for (const prop of ['offsetWidth', 'clientWidth', 'offsetLeft', 'offsetTop', 'offsetHeight']) {
    Object.defineProperty(source, prop, {
      configurable: true,
      get() {
        events.push(`read:${prop}`);
        return dims[prop];
      },
    });
  }
  Object.defineProperty(source, 'scrollTop', {
    configurable: true,
    get() {
      events.push('read:scrollTop');
      return dims.scrollTop;
    },
    set(value) {
      dims.scrollTop = value;
    },
  });

  const rawStyle = layer.style;
  const styleProxy = new Proxy(rawStyle, {
    set(target, prop, value) {
      events.push(`write:${String(prop)}`);
      target[prop] = value;
      return true;
    },
  });
  Object.defineProperty(layer, 'style', { configurable: true, get: () => styleProxy });

  let computedStyleCalls = 0;
  let currentFontSize = '14px';
  window.getComputedStyle = () => {
    computedStyleCalls += 1;
    events.push('read:getComputedStyle');
    return {
      boxSizing: 'border-box',
      direction: 'ltr',
      fontFamily: 'sans-serif',
      fontSize: currentFontSize,
      fontStyle: 'normal',
      fontWeight: '400',
      fontStretch: 'normal',
      fontVariant: 'normal',
      fontKerning: 'auto',
      fontFeatureSettings: 'normal',
      fontVariationSettings: 'normal',
      fontOpticalSizing: 'auto',
      lineHeight: '20px',
      letterSpacing: '0px',
      wordSpacing: '0px',
      textIndent: '0px',
      textTransform: 'none',
      textRendering: 'auto',
      tabSize: '2',
      whiteSpace: 'pre-wrap',
      wordBreak: 'normal',
      overflowWrap: 'break-word',
      lineBreak: 'auto',
      hyphens: 'none',
      paddingTop: '8px',
      paddingBottom: '8px',
      paddingLeft: '10px',
      paddingRight: '10px',
      borderTopWidth: '1px',
      borderRightWidth: '1px',
      borderBottomWidth: '1px',
      borderLeftWidth: '1px',
      borderTopStyle: 'solid',
      borderRightStyle: 'solid',
      borderBottomStyle: 'solid',
      borderLeftStyle: 'solid',
    };
  };

  mirrorTextareaBox(source, layer);
  const firstWrite = events.findIndex((entry) => entry.startsWith('write:'));
  const lastRead = events.findLastIndex((entry) => entry.startsWith('read:'));
  assert.ok(firstWrite > 0 && lastRead < firstWrite, 'all geometry and style reads precede every layer.style write');
  assert.equal(computedStyleCalls, 1);

  events.length = 0;
  mirrorTextareaBox(source, layer);
  assert.equal(computedStyleCalls, 1, 'unchanged typing reuses cached computed styles');
  assert.equal(
    events.filter((entry) => entry.startsWith('write:')).length,
    0,
    'unchanged geometry performs zero style writes'
  );

  // Hook integration: typing characters with active $skill does not re-read getComputedStyle,
  // while ResizeObserver, theme attribute mutation, and font load refresh cached styles.
  const resizeCallbacks = [];
  globalThis.ResizeObserver = class {
    constructor(cb) {
      resizeCallbacks.push(cb);
    }
    observe() {}
    disconnect() {}
  };
  const fontListeners = new Set();
  Object.defineProperty(document, 'fonts', {
    configurable: true,
    value: {
      addEventListener(type, fn) {
        if (type === 'loadingdone') fontListeners.add(fn);
      },
      removeEventListener(type, fn) {
        if (type === 'loadingdone') fontListeners.delete(fn);
      },
    },
  });

  computedStyleCalls = 0;
  const isSkill = (name) => name === 'review';
  function Harness({ text }) {
    const ref = useRef(null);
    const { layer: highlightLayer } = useComposerSkillHighlight({ textarea: ref, text, isSkill, disabled: false });
    return React.createElement(
      'div',
      null,
      React.createElement('textarea', { ref, value: text, readOnly: true }),
      highlightLayer
    );
  }

  await act(async () => root.render(React.createElement(Harness, { text: '$review check' })));
  assert.equal(computedStyleCalls, 1, 'initial active render populates style cache once');

  await act(async () => root.render(React.createElement(Harness, { text: '$review check more' })));
  await act(async () => root.render(React.createElement(Harness, { text: '$review check more text' })));
  assert.equal(computedStyleCalls, 1, 'typing characters does not call getComputedStyle again');

  currentFontSize = '16px';
  await act(async () => {
    for (const cb of resizeCallbacks) cb();
  });
  assert.equal(computedStyleCalls, 2, 'ResizeObserver refreshes cached styles');
  assert.equal(document.querySelector('.composer-skill-highlight')?.style.fontSize, '16px');

  currentFontSize = '18px';
  await act(async () => {
    document.documentElement.setAttribute('data-mixdog-theme', 'dark');
    await Promise.resolve();
  });
  assert.equal(computedStyleCalls, 3, 'theme attribute change refreshes cached styles');
  assert.equal(document.querySelector('.composer-skill-highlight')?.style.fontSize, '18px');

  currentFontSize = '20px';
  await act(async () => {
    for (const listener of fontListeners) listener();
  });
  assert.equal(computedStyleCalls, 4, 'font loadingdone event refreshes cached styles');
  assert.equal(document.querySelector('.composer-skill-highlight')?.style.fontSize, '20px');
});

// Every keystroke replaces the text field's child text. For each element around the field that carries a `:has()` with
// a combinator after it, Chromium then restyles everything inside that element, whether or not the rule applies (a
// phone's rule on the desktop too).
const AROUND_THE_FIELD = /\.composer(?:-region|-input-row|-text-field)?(?![\w-])/;
function restylesAtEachKey(selector) {
  return compounds(selector)
    .slice(0, -1)
    .some(({ compound }) => {
      const tested = compound.indexOf(':has(');
      return tested >= 0 && AROUND_THE_FIELD.test(compound.slice(0, tested));
    });
}

/** Every selector of the renderer's stylesheets in a rule whose list `holds` accepts, with where it stands. */
function selectorsWhere(holds) {
  const found = [];
  for (const name of fs.readdirSync(rendererDir, { recursive: true }).filter((file) => file.endsWith('.css'))) {
    postcss.parse(fs.readFileSync(path.join(rendererDir, name), 'utf8')).walkRules((rule) => {
      if (!holds(rule.selector)) return;
      for (const selector of splitTopLevel(rule.selector))
        found.push({ selector, at: `${name}:${rule.source.start.line} ${selector}` });
    });
  }
  return found;
}
const hasSelectors = () => selectorsWhere((list) => list.includes(':has('));

// A sibling rule for just any element is tried on each one in the app, and marks its parent: from then on every node set
// in that parent restyles all it holds (a conversation's every icon and word at each new row).
const followsForAny = (selector) =>
  compounds(selector).some(
    ({ combinator, compound }) =>
      /[+~]/.test(combinator) &&
      !/[.#[a-z]/i.test(compound.replace(/:(?:not|has)\((?:[^()]|\([^()]*\))*\)|::?[\w-]+/g, ''))
  );

test('no stylesheet has a sibling rule for just any element', () => {
  for (const costly of ['.list > * + *', '.mark + :not(:empty)::before', '.layer[data-raised] ~ *'])
    assert.ok(followsForAny(costly), costly);
  for (const cheap of ['.list > li + li', '.layer[data-raised] ~ :is(body > *)', '.list > * + .row', '.list > * > *'])
    assert.equal(followsForAny(cheap), false, cheap);
  assert.deepEqual(
    selectorsWhere((list) => /[+~]/.test(list))
      .filter(({ selector }) => followsForAny(selector))
      .map(({ at }) => at),
    []
  );
});

// A :has() on a box around a conversation that looks past its children marks every node of the conversation: Chromium
// then climbs to the box at each node set in it, and restyles all it holds (850 elements at a key in a split pane).
const AROUND_THE_CONVERSATION =
  /^(?:html|body|:root|#root)(?![\w-])|\.(?:app-shell|desktop-body|main-panel|pane-split(?:-cell)?|pane-leaf|pane-cell|pane-surface-stack|pane-conversation-slot|persistent-pane-surface|workspace|conversation)(?![\w-])/;
function looksThroughTheConversation(selector) {
  return compounds(selector).some(({ compound }) => {
    const [box, ...tests] = compound.split(':has(');
    return (
      AROUND_THE_CONVERSATION.test(box) &&
      tests.some((rest) => {
        let end = 0;
        for (let depth = 1; depth > 0; end += 1) depth += { '(': 1, ')': -1 }[rest[end]] ?? 0;
        return splitTopLevel(rest.slice(0, end - 1)).some(
          (looked) => !looked.startsWith('>') || compounds(looked.slice(1).trim()).length > 1
        );
      })
    );
  });
}

test('no stylesheet looks through a whole pane with a :has() on a box around the conversation', () => {
  for (const costly of [
    '.pane-leaf:has(.pane-side-dock[data-expanded="true"])',
    '.pane-leaf:has(> .pane-cell > .pane-side-dock[data-expanded="true"])',
    'html:not([data-mixdog-mobile-tabs]) .pane-cell.is-focused:has(> .session-rail, .btw-card) > .pane-side-dock',
  ])
    assert.ok(looksThroughTheConversation(costly), costly);
  for (const cheap of [
    '.pane-leaf:has(> .pane-cell.is-focused)',
    '.pane-cell:has(> .session-rail:not([hidden])) > .pane-side-dock:not([data-expanded="true"])',
    '.conversation-find-anchor:has(.conversation-find-scope) > .terminal-find',
  ])
    assert.equal(looksThroughTheConversation(cheap), false, cheap);
  assert.deepEqual(
    hasSelectors()
      .filter(({ selector }) => looksThroughTheConversation(selector))
      .map(({ at }) => at),
    []
  );
});

test('no stylesheet restyles the composer at each key through a :has() on an element around its text field', () => {
  for (const costly of [
    '.composer-region:has(.btw-card) .composer',
    '.composer-region:has(> .composer-island-slot .composer-island-approval > .approval-prompt:not([data-settled])) > .composer',
    '.composer-input-row:has(.composer-selected-skill) textarea',
    'html[data-mixdog-mobile-tabs] .composer:has(.composer-mic.is-recording) .send-button:disabled',
    ':is(.studio-dock, .composer-region):has(.btw-card) .composer',
  ])
    assert.ok(restylesAtEachKey(costly), costly);
  for (const cheap of [
    '.composer-tray:has(.btw-card) ~ .composer',
    '.composer:has(.session-context-indicator[data-open="true"])',
    '.composer-region > .composer-island-slot:has(.composer-island-approval) ~ .composer',
  ])
    assert.equal(restylesAtEachKey(cheap), false, cheap);

  const tested = hasSelectors();
  assert.ok(tested.length > 200, `the renderer's stylesheets were read (${tested.length} selectors)`);
  assert.deepEqual(
    tested.filter(({ selector }) => restylesAtEachKey(selector)).map(({ at }) => at),
    []
  );
});
