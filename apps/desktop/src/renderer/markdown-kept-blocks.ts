import {
  cloneElement,
  createContext,
  createElement,
  Fragment,
  type ReactElement,
  type ReactNode,
  isValidElement,
  useContext,
  useLayoutEffect,
  useMemo,
  useRef,
} from 'react';

import { changedRuns } from './changed-runs';
import type { MarkdownAstRoot } from './markdown-ast';

type AstNode = MarkdownAstRoot['children'][number];

/** Whether a changed text keeps the DOM of the blocks it did not change (a file that is rewritten while it is read): the
 *  browser holds the reader's place by them. A body's own keys count its blocks, so one added on top would give every
 *  block below it another's DOM. */
export const MarkdownKeptBlocksContext = createContext(false);

interface Blocks {
  readonly texts: readonly string[];
  readonly tags: readonly string[];
  readonly keys: readonly number[];
  readonly made: number;
}

function nodeText(node: AstNode): string {
  if (node.type === 'text') return String(node.value ?? '');
  return (node.children ?? []).map(nodeText).join('');
}

function keyedBlocks(root: MarkdownAstRoot, last: Blocks): Blocks {
  const elements = root.children.filter((node) => node.type === 'element');
  const tags = elements.map((node) => node.tagName ?? '');
  const texts = elements.map((node, index) => `${tags[index]}\0${nodeText(node)}`);
  let { made } = last;
  const keys: number[] = [];
  let from = 0;
  for (const run of changedRuns(last.texts, texts)) {
    keys.push(...last.keys.slice(from, run.from));
    // A changed block takes over from the one it replaces, as an edited paragraph does.
    for (let index = run.start; index < run.end; index += 1) {
      const old = run.from + index - run.start;
      keys.push(old < run.to && last.tags[old] === tags[index] ? last.keys[old] : made++);
    }
    from = run.to;
  }
  keys.push(...last.keys.slice(from));
  return { texts, tags, keys, made };
}

const NO_BLOCKS: Blocks = { texts: [], tags: [], keys: [], made: 0 };

/** `body`, the elements made of `root`, each top-level block under a key that stays with its text. */
export function useKeptBlocks(root: MarkdownAstRoot, body: ReactNode): ReactNode {
  const on = useContext(MarkdownKeptBlocksContext);
  const last = useRef(NO_BLOCKS);
  const blocks = useMemo(() => (on ? keyedBlocks(root, last.current) : null), [on, root]);
  useLayoutEffect(() => {
    if (blocks) last.current = blocks;
  }, [blocks]);
  if (!blocks || !isValidElement<{ children?: ReactNode }>(body) || !Array.isArray(body.props.children)) return body;
  let index = 0;
  let key = 'start';
  let after = 0;
  return (body.props.children as ReactNode[]).map((child) => {
    if (isValidElement(child)) {
      key = String(blocks.keys[index++]);
      after = 0;
      return cloneElement(child as ReactElement, { key });
    }
    // What follows a block, its line break and raw HTML as text, stays with it: matched by position instead, it would have
    // React insert the blocks anew.
    return createElement(Fragment, { key: `after-${key}-${after++}` }, child);
  });
}
