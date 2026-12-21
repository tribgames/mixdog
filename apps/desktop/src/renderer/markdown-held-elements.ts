import { cloneElement, Fragment, type ReactElement, type ReactNode } from 'react';
import { jsx, jsxs } from 'react/jsx-runtime';
import { type Components, toJsxRuntime } from 'hast-util-to-jsx-runtime';

import type { MarkdownAstRoot } from './markdown-ast';
import { PLACE_PROP } from './markdown-block-parking';

type AstNode = MarkdownAstRoot['children'][number];

/** The element made of a tree node, with the code blocks inside it: how many, and how many stand before it in its body
 *  (each code block is told its place by that count). */
interface HeldElement {
  readonly element: ReactElement;
  readonly codes: number;
  readonly before: number;
}

/** The elements a body's renders made of its tree's nodes. A node never changes, so while its body makes elements the same
 *  way (the same components, the same place in its reply) the one made of it stands for it again. */
export type HeldElements = WeakMap<object, HeldElement>;

/** A node of the tree being made into elements: `held` when the element made of it before stands for it. */
interface Placed extends Omit<HeldElement, 'element'> {
  readonly node: AstNode;
  readonly held: ReactElement | null;
}

/** `root` as React elements of `components`. `place`: where the tree is in a reply whose blocks park (null: they do not).
 *  With `held`, a node whose element it holds is not read again, and the elements made now are added to it: the work goes
 *  with the nodes that are new. */
export function markdownElements(
  root: MarkdownAstRoot,
  components: object,
  place: string | null,
  held: HeldElements | null
): ReactNode {
  // The tree's elements in the order toJsxRuntime makes them: each after those inside it.
  const order: Placed[] = [];
  let counted = 0;
  const toMake = (children: readonly AstNode[], known: HeldElements): AstNode[] =>
    children.map((node) => {
      if (node.type !== 'element') return node;
      const before = counted;
      const made = known.get(node);
      if (made && (made.codes === 0 || made.before === before)) {
        counted += made.codes;
        order.push({ node, held: made.element, codes: made.codes, before });
        return { type: 'element', tagName: node.tagName, children: [] };
      }
      const inner = { ...node, children: toMake(node.children ?? [], known) };
      if (node.tagName === 'pre') counted += 1;
      order.push({ node, held: null, codes: counted - before, before });
      return inner;
    });
  const tree = held ? { ...root, children: toMake(root.children, held) } : root;

  const { pre } = components as { pre?: unknown };
  let made = 0;
  let codes = 0;
  const created =
    (create: typeof jsx): typeof jsx =>
    (type, props, key) => {
      const placed = order[made++];
      if (placed?.held) {
        codes += placed.codes;
        return placed.held.key === key ? placed.held : cloneElement(placed.held, { key });
      }
      const given = props as { node?: unknown; [PLACE_PROP]?: string };
      // A code block is handed its tree node: a copy control tells a new text by it. No other component takes the node.
      if (type === pre) {
        if (placed) given.node = placed.node;
        if (place !== null) given[PLACE_PROP] = `${place}/${codes}`;
        codes += 1;
      } else if (given.node !== undefined) delete given.node;
      const element = create(type, given, key);
      if (placed) held?.set(placed.node, { element, codes: placed.codes, before: placed.before });
      return element;
    };
  return toJsxRuntime(tree as never, {
    Fragment,
    jsx: created(jsx),
    jsxs: created(jsxs),
    components: components as Partial<Components>,
    ignoreInvalidStyle: true,
    passKeys: true,
    passNode: true,
  }) as ReactNode;
}
