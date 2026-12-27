import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'HTMLElement', 'Event', 'Node', 'Element', 'MouseEvent', 'KeyboardEvent', 'UIEvent'],
  actEnvironment: false,
});
test.after(restore);
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const { Range } = await import('monaco-editor/esm/vs/editor/common/core/range.js');
const { Selection } = await import('monaco-editor/esm/vs/editor/common/core/selection.js');
const { editorOn, textModel } = await import('./test-support/editor-text-model.mjs');
const { normalizeEditorModelText } = await import('./editor-file-loader.ts');
const { replaceEditorModelText } = await import('./editor-pane-session-load.ts');

const lf = (text) => text.replaceAll('\r\n', '\n');

test('undo and redo across a reload that changed the line endings return the exact texts', () => {
  const opened = 'one\ntwo\nthree\nfour\nfive\n';
  const rewritten = 'one\n2\nthree\nfour\n5\nsix\n';
  for (const [before, after] of [
    [opened.replaceAll('\n', '\r\n'), rewritten],
    [opened, rewritten.replaceAll('\n', '\r\n')],
  ]) {
    const model = textModel(before);
    model.pushEditOperations([], [{ range: new Range(3, 6, 3, 6), text: '!' }], () => null);
    const typed = model.getValue();
    replaceEditorModelText(model, after);
    assert.equal(model.getValue(), after);

    // The lines come back first, then their line endings, then what was typed before.
    model.undo();
    assert.equal(lf(model.getValue()), lf(typed));
    model.undo();
    assert.equal(model.getValue(), typed);
    model.undo();
    assert.equal(model.getValue(), before);
    assert.equal(model.canUndo(), false);

    while (model.canRedo()) model.redo();
    assert.equal(model.getValue(), after);
  }
});

test('a reload that changed only the line endings is one undo step; a text without a line break keeps them', () => {
  const model = textModel('one\r\ntwo\r\n');
  replaceEditorModelText(model, 'one\ntwo\n');
  model.undo();
  assert.equal(model.getValue(), 'one\r\ntwo\r\n');
  assert.equal(model.canUndo(), false);
  model.redo();
  assert.equal(model.getValue(), 'one\ntwo\n');
  replaceEditorModelText(model, 'single line');
  assert.equal(model.getEOL(), '\n');
  const crlf = textModel('a\r\nb');
  replaceEditorModelText(crlf, 'single line');
  assert.equal(crlf.getEOL(), '\r\n');
});

test('a reload keeps the indentation of a blank line the user has just made', () => {
  const saved = 'if (a) {\n  b();\n  \n}\n';
  /** Enter at the end of `b();`: Monaco indents the new line, and trims it with the next edit that leaves it alone. */
  const entered = () => {
    const model = textModel('if (a) {\n  b();\n}\n');
    model.pushEditOperations(
      [],
      [{ range: new Range(2, 7, 2, 7), text: '\n  ', isAutoWhitespaceEdit: true }],
      () => null
    );
    assert.equal(model.getValue(), saved);
    return model;
  };

  const hidden = entered();
  const elsewhere = saved.replace('if (a)', 'if (c)');
  replaceEditorModelText(hidden, elsewhere);
  assert.equal(hidden.getValue(), elsewhere);

  const breaks = entered();
  replaceEditorModelText(breaks, saved.replaceAll('\n', '\r\n'));
  assert.equal(breaks.getValue(), saved.replaceAll('\n', '\r\n'));

  const shown = entered();
  const above = saved.replace('  \n}', '  c();\n  \n}');
  replaceEditorModelText(shown, above, editorOn(shown, { selections: [new Selection(3, 3, 3, 3)], scrollTop: 0 }));
  assert.equal(shown.getValue(), above);
});

test('the buffer becomes the wanted text, and undo and redo return both, whatever the two are', () => {
  let seed = 7;
  const random = (limit) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed % limit;
  };
  const words = ['', 'a', 'b', 'c', 'd', ' ', 'x\u2028y', '\u{1f600}'];
  const text = (breaks) => {
    let built = words[random(words.length)];
    for (let line = random(9); line > 0; line -= 1)
      built += breaks[random(breaks.length)] + words[random(words.length)];
    return normalizeEditorModelText(built);
  };
  for (let round = 0; round < 1000; round += 1) {
    const before = text([['\n'], ['\r\n']][random(2)]);
    const after = text([['\n'], ['\r\n'], ['\n', '\r\n', '\r']][random(3)]);
    const model = textModel(before);
    replaceEditorModelText(model, after);
    assert.equal(model.getValue(), after);
    while (model.canUndo()) model.undo();
    assert.equal(model.getValue(), before);
    while (model.canRedo()) model.redo();
    assert.equal(model.getValue(), after);
    model.dispose();
  }
});
