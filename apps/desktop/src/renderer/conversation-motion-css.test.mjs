import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import postcss from 'postcss';

const directory = new URL('./', import.meta.url);
/** The stylesheets of the rows, the composer and the cards over it. */
const SHEETS = [
  'agent-chat.css',
  ...readdirSync(new URL('desktop/', directory))
    .filter((name) => /^1[25]-.*\.css$/.test(name))
    .map((name) => `desktop/${name}`),
];
/** A transition of any of these lays the conversation out again on each of its frames. */
const LAYOUT_PROPERTY =
  /^(?:all|(?:min-|max-)?(?:width|height|(?:inline|block)-size)|margin|padding|inset|top|right|bottom|left|flex|gap|font-size|line-height|grid)/;

const reduced = (rule) =>
  rule.parent?.type === 'atrule' && /prefers-reduced-motion:\s*reduce/.test(rule.parent.params ?? '');

// @test-input ./agent-chat.css
// @test-input ./desktop/
test('a transition in the conversation moves things by transform, at a duration reduced motion ends', () => {
  const problems = [];
  let transitions = 0;
  for (const sheet of SHEETS) {
    const css = postcss.parse(readFileSync(new URL(sheet, directory), 'utf8'));
    const stilled = new Set();
    css.walkDecls('transition', (decl) => {
      if (decl.value === 'none' && reduced(decl.parent)) stilled.add(decl.parent.selector);
    });
    css.walkDecls('transition', (decl) => {
      if (decl.value === 'none') return;
      for (const transition of postcss.list.comma(decl.value)) {
        transitions += 1;
        const where = `${sheet}:${decl.source.start.line} ${transition}`;
        if (LAYOUT_PROPERTY.test(transition)) problems.push(`${where}: eases a layout property`);
        if (
          /^transform\b/.test(transition) &&
          !/var\(--mx-motion-/.test(transition) &&
          !stilled.has(decl.parent.selector)
        )
          problems.push(`${where}: moves under reduced motion`);
      }
    });
  }
  assert.ok(transitions > 0, 'the stylesheets declare transitions');
  assert.deepEqual(problems, []);
});
