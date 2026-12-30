// What the stylesheets mean for a mouse at rest does not apply while a finger is in use (`data-mixdog-touch` on <html>,
// src/renderer/touch-gestures.ts), whatever the device's own (hover) media feature says:
// - `:hover` matches nothing; in a rule that only paints it matches what the finger presses, for as long as it does;
// - `@media (hover: hover)` does not apply;
// - `@media (hover: none)` applies, through a copy of its rules right behind it.
import { readFile } from 'node:fs/promises';
import type { Plugin as EsbuildPlugin } from 'esbuild';
import postcss, { type AtRule, type ChildNode, type Container, type Plugin as PostcssPlugin, type Rule } from 'postcss';
import { closeParen, LEGACY_PSEUDO_ELEMENTS, splitTopLevel } from './css-subject-buckets.ts';

/** Every element while a finger is in use; adds no specificity. */
const TOUCH = ':where(html[data-mixdog-touch], html[data-mixdog-touch] *)';
const NOT_TOUCH = `:not(${TOUCH})`;
const PRESSED = `:active${TOUCH}`;

/** Escapes, strings and attribute selectors whole, so that nothing in them reads as a pseudo-class. */
const TOKEN =
  /\\[\s\S]|"(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*'|\[(?:\\[\s\S]|"(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*'|[^\]"'\\])*\]|::?[\w-]+|[\s>+~,]+|[()]/g;
const BREAK = /^[\s>+~,]/;
const isPseudoElement = (token: string): boolean =>
  token.startsWith('::') || (token.startsWith(':') && LEGACY_PSEUDO_ELEMENTS.has(token.slice(1).toLowerCase()));

const isGuarded = (selector: string, at: number): boolean =>
  selector.startsWith(NOT_TOUCH, at) || selector.slice(0, at).endsWith(NOT_TOUCH);

/** Declarations that change the look alone: nothing they do shows, moves, sizes or enables anything. */
const PAINT =
  /^(?:background(?:-.+)?|color|border(?:-[a-z]+)*-color|box-shadow|outline(?:-.+)?|fill|stroke(?:-.+)?|text-decoration(?:-.+)?|text-underline-offset|cursor)$/i;

/** Whether a rule only paints. A custom property counts by its value: a measure is no paint. */
function onlyPaints(rule: Rule): boolean {
  let paints = false;
  let other = false;
  rule.walkDecls(({ prop, value }) => {
    const painted = prop.startsWith('--')
      ? !/^(?:[-+.]?\d|(?:calc|min|max|clamp)\()/i.test(value.trim())
      : /^transition(?:-property)?$/i.test(prop)
        ? splitTopLevel(value).every((item) => PAINT.test(item.split(/\s/)[0]))
        : PAINT.test(prop);
    if (painted) paints = true;
    else other = true;
  });
  return paints && !other;
}

/** `text` with its `:hover`s written as `other`. */
const withoutHover = (text: string, other: string): string =>
  text.replace(TOKEN, (token) => (token.toLowerCase() === ':hover' ? other : token));

/** A `:has()` that asks for a hover, guarded from outside: Safari before 17.2 does not update a `:has()` holding a
 *  selector of an ancestor (WebKit 253944). A finger has what it asks for beside the hover, and with `press` its press. */
function guardHas(has: string, press: boolean): string {
  const mouse = `${has}${NOT_TOUCH}`;
  const argument = has.slice(has.indexOf('(') + 1, -1);
  const needsHover = splitTopLevel(argument).every((complex) => /:hover/i.test(complex.replace(/\([\s\S]*\)/, '')));
  if (needsHover && !press) return mouse;
  return `:is(${mouse}, ${withoutHover(has, press ? ':active' : ':not(*)')}${TOUCH})`;
}

/** The selector list with every `:hover` narrowed to `:hover:not(TOUCH)`, or with `press` to that or a finger's press;
 *  null where one cannot be. */
export function guardHover(selector: string, press = false): string | null {
  const places = new Set<number>();
  const edits: Array<[from: number, to: number, text: string]> = [];
  let read = 0;
  // Where the pseudo-element of the compound being read begins, one entry per open parenthesis.
  const elements = [-1];
  for (const { 0: token, index } of selector.matchAll(TOKEN)) {
    if (index < read) continue;
    const last = elements.length - 1;
    const end = token.toLowerCase() === ':has' ? closeParen(selector, index + token.length) : -1;
    const has = selector.slice(index, end);
    if (end >= 0 && withoutHover(has, '') !== has) {
      if (elements.some((element) => element >= 0)) return null;
      if (!isGuarded(selector, end)) edits.push([index, end, guardHas(has, press)]);
      read = end;
    } else if (token === '(') elements.push(-1);
    else if (token === ')') elements.pop();
    else if (BREAK.test(token)) elements[last] = -1;
    else if (isPseudoElement(token)) elements[last] = elements[last] < 0 ? index : elements[last];
    else if (token.toLowerCase() === ':hover') {
      const within = elements.findIndex((element) => element >= 0);
      // Behind a pseudo-element only a few pseudo-classes are allowed: the element it belongs to takes the guard.
      if (within >= 0 && within !== last) return null;
      const end = index + token.length;
      if (within >= 0) places.add(elements[within]);
      else if (!isGuarded(selector, end))
        edits.push([index, end, press ? `:is(:hover${NOT_TOUCH}, ${PRESSED})` : `${token}${NOT_TOUCH}`]);
    }
  }
  for (const at of places) if (!isGuarded(selector, at)) edits.push([at, at, NOT_TOUCH]);
  let guarded = selector;
  for (const [from, to, text] of edits.sort((a, b) => b[0] - a[0]))
    guarded = guarded.slice(0, from) + text + guarded.slice(to);
  return guarded;
}

/** `condition` on the subject of every selector of the list, before its pseudo-element. */
export function onSubject(selector: string, condition: string): string {
  return splitTopLevel(selector)
    .map((complex) => {
      let depth = 0;
      let element = -1;
      for (const { 0: token, index } of complex.matchAll(TOKEN)) {
        if (token === '(') depth += 1;
        else if (token === ')') depth -= 1;
        else if (depth > 0) continue;
        else if (BREAK.test(token)) element = -1;
        else if (element < 0 && isPseudoElement(token)) element = index;
      }
      const at = element < 0 ? complex.length : element;
      return condition === NOT_TOUCH && isGuarded(complex, at)
        ? complex
        : complex.slice(0, at) + condition + complex.slice(at);
    })
    .join(',\n');
}

interface HoverMedia {
  /** A query asks for a mouse: the block is for no finger as it stands. */
  guarded: boolean;
  /** The queries under which the rules apply to a finger, '' for always; null when the block itself covers that. */
  touch: string[] | null;
}

/** Reads a media query list that names the hover feature; null for a form not known here. */
export function readHoverMedia(params: string): HoverMedia | null {
  const always: string[] = [];
  const withoutMouse: string[] = [];
  let guarded = false;
  for (const query of splitTopLevel(params)) {
    if (!/hover/i.test(query)) {
      always.push(query);
      continue;
    }
    if (/^not\b/i.test(query)) return null;
    const rest: string[] = [];
    let mouse = false;
    for (const term of query.split(/\s+and\s+/i)) {
      const feature = /^\(\s*hover\s*(?::\s*(hover|none)\s*)?\)$/i.exec(term);
      if (!feature && /hover/i.test(term)) return null;
      if (!feature) rest.push(term);
      else if (feature[1]?.toLowerCase() !== 'none') mouse = true;
    }
    if (mouse) guarded = true;
    else withoutMouse.push(rest.join(' and '));
  }
  const touch = guarded ? [...always, ...withoutMouse] : withoutMouse;
  return { guarded, touch: touch.length > 0 ? touch : null };
}

const GROUPING = /^(?:media|supports|container|layer|scope|starting-style)$/i;

/** Whether a node stands in a block for a mouse alone. */
function forMouse(node: ChildNode): boolean {
  for (let parent = node.parent as Container | undefined; parent; parent = parent.parent as Container | undefined)
    if (parent.type === 'atrule' && readHoverMedia((parent as AtRule).params)?.guarded) return true;
  return false;
}

/** The rule a node is nested in. */
function ownerOf(node: Container): Rule | null {
  for (let parent = node.parent; parent; parent = parent.parent)
    if (parent.type === 'rule') return parent as unknown as Rule;
  return null;
}

/** `condition` on the subjects of the outermost rules in `block`; those nested in them follow by `&`. */
function conditionRules(block: Container, condition: string, owner: Rule | null): void {
  if (owner && block.nodes?.some((node) => node.type === 'decl')) {
    if (splitTopLevel(owner.selector).length > 1 || (owner.selector.match(TOKEN) ?? []).some(isPseudoElement))
      throw block.error('A hover media query with declarations nested in this rule: write it around the rule.');
    const own = postcss.rule({ selector: '&', source: block.source });
    own.append(block.nodes);
    block.append(own);
  }
  block.each((node) => {
    if (node.type === 'rule') node.selector = onSubject(node.selector, condition);
    else if (node.type !== 'atrule') return;
    else if (!GROUPING.test(node.name))
      throw block.error(
        `@${node.name} in a hover media query cannot be kept from a finger or a mouse: write it outside.`
      );
    else if (node.nodes) conditionRules(node, condition, owner);
  });
}

/** The rules of `media` for a finger: under `queries`, or under none when one of them is always met. */
function touchCopy(media: AtRule, queries: string[], owner: Rule | null): ChildNode[] {
  const copy = media.clone();
  copy.walkComments((comment) => {
    comment.remove();
  });
  conditionRules(copy, TOUCH, owner);
  if (queries.includes('')) return copy.nodes ?? [];
  copy.params = queries.join(', ');
  return [copy];
}

/** The text without spacing, and without the guards a second run finds on what the first one copied. */
const compact = (nodes: ChildNode[]): string =>
  nodes
    .join('')
    .replaceAll(NOT_TOUCH, '')
    .replace(/[\s;]+/g, '');

function followedByCopy(media: AtRule, copy: ChildNode[]): boolean {
  const siblings = media.parent?.nodes ?? [];
  const next = siblings.indexOf(media) + 1;
  return compact(siblings.slice(next, next + copy.length)) === compact(copy);
}

function rewriteMedia(media: AtRule): void {
  const read = readHoverMedia(media.params);
  if (!read)
    throw media.error(
      `"${media.params}": only (hover: hover) and (hover: none), joined by "and" or commas, are known.`
    );
  if (!media.nodes) return;
  const owner = ownerOf(media);
  const copy = read.touch ? touchCopy(media, read.touch, owner) : [];
  if (copy.length > 0 && !followedByCopy(media, copy)) media.after(copy);
  if (read.guarded) conditionRules(media, NOT_TOUCH, owner);
}

export function cssTouchHover(): PostcssPlugin {
  return {
    postcssPlugin: 'mixdog-css-touch-hover',
    // After every plugin's rules: css-subject-buckets.ts reads the selectors as they are written.
    OnceExit(root) {
      root.walkRules((rule) => {
        if (!/:hover/i.test(rule.selector)) return;
        const guarded = guardHover(rule.selector, onlyPaints(rule) && !forMouse(rule));
        if (guarded === null) throw rule.error('":hover" inside a pseudo-class of a pseudo-element cannot be guarded.');
        if (guarded !== rule.selector) rule.selector = guarded;
      });
      const medias: AtRule[] = [];
      root.walkAtRules(/^media$/i, (media) => {
        if (/hover/i.test(media.params)) medias.push(media);
      });
      // The inner ones first, so that a copy of an outer one holds them done.
      for (const media of medias.reverse()) rewriteMedia(media);
    },
  };
}
cssTouchHover.postcss = true;

/** The same for a bundle esbuild makes of the renderer's stylesheets. */
export const cssTouchHoverEsbuild: EsbuildPlugin = {
  name: 'mixdog-css-touch-hover',
  setup(builder) {
    const loader = builder.initialOptions.loader?.['.css'] ?? 'css';
    if (loader === 'empty') return;
    const processor = postcss([cssTouchHover()]);
    builder.onLoad({ filter: /\.css$/, namespace: 'file' }, async ({ path }) => {
      const css = await readFile(path, 'utf8');
      if (!/hover/i.test(css)) return undefined;
      return { contents: processor.process(css, { from: path, map: false }).css, loader };
    });
  },
};
