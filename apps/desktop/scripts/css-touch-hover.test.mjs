import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { test } from 'node:test';
import { transformSync } from 'esbuild';
import postcss from 'postcss';
import { closeParen, cssSubjectBuckets, specificity } from './css-subject-buckets.ts';
import { cssTouchHover } from './css-touch-hover.ts';

// @test-input ../src/renderer/
const renderer = new URL('../src/renderer/', import.meta.url);

const TOUCH = ':where(html[data-mixdog-touch], html[data-mixdog-touch] *)';
const run = (css) => postcss([cssTouchHover()]).process(css, { from: undefined });
/** The transform's output with TOUCH written `T`, on one line. */
const short = (css) => run(css).css.replaceAll(TOUCH, 'T').replace(/\s+/g, ' ').replaceAll('}@', '} @').trim();

const HOVERS = [
  ['.a:hover > .b', '.a:hover:not(T) > .b'],
  ['.a:is(:hover, :focus-within) .b', '.a:is(:hover:not(T), :focus-within) .b'],
  ['.a:not(:hover)', '.a:not(:hover:not(T))'],
  // No guard inside `:has()`: Safari before 17.2 does not update it there. What else it asks for holds for a finger.
  ['.a:has(> .b:hover) .c', '.a:has(> .b:hover):not(T) .c'],
  ['.a:has(> .b:hover, .c)', '.a:is(:has(> .b:hover, .c):not(T), :has(> .b:not(*), .c)T)'],
  ['.a:has(> .b:is(:hover, :focus))', '.a:is(:has(> .b:is(:hover, :focus)):not(T), :has(> .b:is(:not(*), :focus))T)'],
  ['.a:has(.b):hover', '.a:has(.b):hover:not(T)'],
  ['.a:where(.b:hover) .c, .d:hover', '.a:where(.b:hover:not(T)) .c, .d:hover:not(T)'],
  ['.a:hover::before', '.a:hover:not(T)::before'],
  ['.a:hover:not(:disabled)', '.a:hover:not(T):not(:disabled)'],
  // Behind a pseudo-element `:not()` is no valid selector and would drop the rule.
  ['*::-webkit-scrollbar-thumb:hover', '*:not(T)::-webkit-scrollbar-thumb:hover'],
  ['.a::-webkit-scrollbar-thumb:hover, .b:hover', '.a:not(T)::-webkit-scrollbar-thumb:hover, .b:hover:not(T)'],
  ['.hover\\:x, [title=":hover"], .a:focus-within:active', '.hover\\:x, [title=":hover"], .a:focus-within:active'],
];

test('every :hover, however nested, stops matching under a finger and keeps its weight', () => {
  for (const [selector, expected] of HOVERS) {
    assert.equal(short(`${selector} { opacity: 1 }`), `${expected} { opacity: 1 }`);
    const written = expected.replaceAll('T', TOUCH);
    assert.deepEqual(specificity(written), specificity(selector), selector);
  }
});

const PAINTED = [
  ['.a:hover:not(:disabled) > .b', '.a:P:not(:disabled) > .b'],
  ['.a:is(:hover, :focus-within):not(:hover)', '.a:is(:P, :focus-within):not(:P)'],
  ['.a:has(> .b:hover)::before', '.a:is(:has(> .b:hover):not(T), :has(> .b:active)T)::before'],
  ['.a:has(.b:is(:hover, :focus))', '.a:is(:has(.b:is(:hover, :focus)):not(T), :has(.b:is(:active, :focus))T)'],
  ['.a:hover:where(:active, html:not([x]) *)', '.a:P:where(:active, html:not([x]) *)'],
  ['*::-webkit-scrollbar-thumb:hover', '*:not(T)::-webkit-scrollbar-thumb:hover'],
];
const PRESS = 'is(:hover:not(T), :activeT)';

test('in a rule that only paints, :hover is also what a finger presses, with the same weight', () => {
  for (const [selector, pressed] of PAINTED) {
    const expected = pressed.replaceAll('P', PRESS);
    assert.equal(short(`${selector} { color: red }`), `${expected} { color: red }`);
    assert.deepEqual(specificity(expected.replaceAll('T', TOUCH)), specificity(selector), selector);
  }
  const paints = (declarations) => short(`.a:hover { ${declarations} }`).includes(':active');
  for (const declarations of [
    'background: red; border-top-color: red; box-shadow: none; outline: 0; cursor: pointer',
    '--fill: var(--x); text-decoration: underline; text-underline-offset: 2px',
    'color: red; transition: color 1s, background 1s',
  ])
    assert.ok(paints(declarations), declarations);
  for (const declarations of [
    'color: red; opacity: 1',
    'background: red; pointer-events: auto',
    '--line: 3px',
    'transition: color 1s, transform 1s',
    'border: 1px solid red',
  ])
    assert.ok(!paints(declarations), declarations);
  assert.ok(
    !short('@media (hover: hover) { .a:hover { color: red } }').includes(':active'),
    'nor in a block for a mouse'
  );
});

test('nested rules, keyframes, @supports, @layer and comments stay as they are', () => {
  assert.equal(
    short('@layer x { .a { /* why */ &:hover { top: 0 } } } @keyframes hover { from { opacity: 0 } }'),
    '@layer x { .a { /* why */ &:hover:not(T) { top: 0 } } } @keyframes hover { from { opacity: 0 } }'
  );
  const other = '@supports selector(:hover) { .a { color: red } } @media (pointer: coarse) { .a { color: red } }';
  assert.equal(short(other), other);
});

test('what (hover: hover) holds is for no finger', () => {
  assert.equal(
    short(
      '@media (hover: hover) and (min-width: 9px) { .a, .b::before { x: y } @supports (a: b) { .c > .d { x: y } } }'
    ),
    '@media (hover: hover) and (min-width: 9px) { .a:not(T), .b:not(T)::before { x: y } @supports (a: b) { .c > .d:not(T) { x: y } } }'
  );
  assert.equal(
    short('@media (hover: hover) { .a:hover { x: y } }'),
    '@media (hover: hover) { .a:hover:not(T) { x: y } }'
  );
  assert.equal(
    short('@media (hover: hover), print { .a { x: y } }'),
    '@media (hover: hover), print { .a:not(T) { x: y } } @media print { .aT { x: y } }',
    'where another query is met, a finger keeps the rules'
  );
});

test('what (hover: none) holds comes a second time for a finger, right behind it', () => {
  assert.equal(
    short('.x { a: b } @media (hover: none) { /* why */ .a, .b::after { x: y } } .z { a: b }'),
    '.x { a: b } @media (hover: none) { /* why */ .a, .b::after { x: y } } .aT, .bT::after { x: y } .z { a: b }'
  );
  assert.equal(
    short('@media (hover: none), (pointer: coarse) { .a { x: y } }'),
    '@media (hover: none), (pointer: coarse) { .a { x: y } } .aT { x: y }'
  );
  assert.equal(
    short('@media screen and (hover: none) and (max-width: 9px) { .a { x: y } }'),
    '@media screen and (hover: none) and (max-width: 9px) { .a { x: y } } @media screen and (max-width: 9px) { .aT { x: y } }'
  );
  assert.equal(
    short('.a { @media (hover: none) { x: y; .b { x: y } } }'),
    '.a { @media (hover: none) { x: y; .b { x: y } } &T { x: y; .b { x: y } } }'
  );
});

test('a form of the query it does not know, or cannot copy, fails the build with its place', () => {
  for (const params of ['not (hover: none)', '(hover: none) or (width > 9px)', '(any-hover: none)'])
    assert.throws(() => run(`@media ${params} { .a { x: y } }`).css, /css.*:1:1: .*are known/);
  const others = ['@keyframes a', '@property --a', '@font-face', '@page', '@position-try --a'];
  for (const hover of ['hover', 'none'])
    for (const rule of others)
      for (const block of [`${rule} { x: y }`, `@supports (a: b) { ${rule} { x: y } }`])
        assert.throws(() => run(`@media (hover: ${hover}) { ${block} }`).css, /write it outside/, `${hover}: ${block}`);
  assert.throws(() => run('.a, .b { @media (hover: hover) { x: y } }').css, /write it around the rule/);
});

test('the copy names the rule it was made from, for the source map', () => {
  const [, , copied] = run('.x {}\n@media (hover: none) {\n  .a { color: red }\n}').root.nodes;
  assert.deepEqual([copied.selector, copied.source.start.line], [`.a${TOUCH}`, 3]);
});

test('every stylesheet of the app takes it once, stays valid CSS and guards its hovers', () => {
  const plugins = [cssSubjectBuckets(), cssTouchHover()];
  let guarded = 0;
  let copied = 0;
  let pressed = 0;
  const uses = new Map();
  const painted = new Map();
  for (const name of readdirSync(renderer, { recursive: true }).filter((file) => file.endsWith('.css'))) {
    const css = readFileSync(new URL(name.replaceAll('\\', '/'), renderer), 'utf8');
    postcss.parse(css).walkDecls(({ prop, value }) => {
      for (const [, used] of value.matchAll(/var\((--[\w-]+)/g))
        uses.set(used, (uses.get(used) ?? new Set()).add(prop));
    });
    if (!css.includes('hover')) continue;
    const once = postcss(plugins).process(css, { from: name }).css;
    assert.equal(postcss(plugins).process(once, { from: name }).css, once, name);
    postcss.parse(once).walkRules(({ selector }) => {
      for (const { index } of selector.matchAll(/:has(?=\()/g))
        assert.ok(!selector.slice(index, closeParen(selector, index + 4)).includes(TOUCH), `${name}: ${selector}`);
    });
    assert.deepEqual(transformSync(once, { loader: 'css', minify: true }).warnings, [], name);
    postcss.parse(once).walkRules((rule) => {
      if (!rule.selector.includes(`:active${TOUCH}`)) return;
      pressed += 1;
      rule.walkDecls(/^--/, ({ prop }) => painted.set(prop, `${name}: ${rule.selector}`));
    });
    guarded += once.split(`:not(${TOUCH})`).length - 1;
    copied += once.replaceAll(`:not(${TOUCH})`, '').split(TOUCH).length - 1;
  }
  assert.ok(pressed > 300, `${pressed} rules a press paints`);
  assert.ok(guarded > 400, `${guarded} guards`);
  assert.ok(copied > 5, `${copied} selectors for a finger`);
  // A custom property counts as paint by its value: none a press sets may reach anything else.
  for (const [property, where] of painted)
    for (const use of uses.get(property) ?? [])
      if (use.startsWith('--')) painted.set(use, where);
      else assert.match(use, /^(?:background|color|fill|stroke|box-shadow|outline|border(?:-\w+)*-color)/, where);
});
