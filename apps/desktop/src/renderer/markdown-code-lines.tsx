import {
  cloneElement,
  isValidElement,
  type ReactElement,
  type ReactNode,
  useContext,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { MarkdownBlock } from './markdown-block';
import { type BlockParking, MarkdownBlockParkingContext, UNIT_ATTRIBUTE } from './markdown-block-parking';

/** Lines in one stretch: about a viewport of them. */
const STRETCH_LINES = 40;

const HASH_SEED = 0x811c9dc5;
const HASH_PRIME = 0x01000193;

function fold(hash: number, text: string): number {
  let next = hash;
  for (let at = 0; at < text.length; at++) next = Math.imul(next ^ text.charCodeAt(at), HASH_PRIME);
  return next;
}

type CodeElement = ReactElement<{ children?: ReactNode; className?: unknown }>;

export interface CodeStretch {
  children: ReactNode[];
  /** Of what the stretch renders, its text and the elements around it: a
   *  stretch that renders otherwise is another block, laid out anew. */
  hash: number;
}

interface OpenElement {
  element: CodeElement | null;
  /** What it holds of the stretch being filled. */
  children: ReactNode[];
  /** A stretch ended inside it. */
  cut: boolean;
}

/** A place in a code block's children: the index at each level down to a
 *  string (an array's items, an element's children), and a place in it. */
interface ChildPlace {
  path: number[];
  offset: number;
}

/** Where the walk of the last stretch stood before one of its strings: the place, the hash and line count so far, and
 *  for each element open there (the stretch itself first) what it held of the stretch and whether a stretch ended in
 *  it. A string that changed is walked again from there, the ones before it not. */
interface StretchMark {
  place: ChildPlace;
  hash: number;
  count: number;
  open: readonly { children: ReactNode[]; length: number; cut: boolean }[];
}

/** What `lineStretches` made of a code block's children, kept to go on from:
 *  the children, their stretches, where each stretch after the first
 *  starts, and the marks of the last stretch. */
export interface StretchMemo {
  children: ReactNode;
  lines: number;
  stretches: CodeStretch[];
  starts: ChildPlace[];
  marks: StretchMark[];
}

const listOf = (node: ReactNode): ReactNode[] => (Array.isArray(node) ? node : [node]);

/** Whether two elements render alike around their children. */
function alike(a: CodeElement, b: CodeElement): boolean {
  if (a.type !== b.type) return false;
  const keys = Object.keys(a.props);
  if (keys.length !== Object.keys(b.props).length) return false;
  return keys.every((key) => key === 'children' || Object.is(a.props[key as 'className'], b.props[key as 'className']));
}

/** Whether `a` comes before `b`; a place on a node comes before every place
 *  inside it. */
function before(a: ChildPlace, b: ChildPlace): boolean {
  const depth = Math.min(a.path.length, b.path.length);
  for (let level = 0; level < depth; level++) {
    if (a.path[level] !== b.path[level]) return a.path[level] < b.path[level];
  }
  if (a.path.length !== b.path.length) return a.path.length < b.path.length;
  return a.offset < b.offset;
}

/** The first place where `next` renders otherwise than `previous` (null:
 *  nowhere). A string is the same only as the same string; an element as one
 *  of the same type and props whose children are the same. */
function firstChange(previous: ReactNode, next: ReactNode): ChildPlace | null {
  const path: number[] = [];
  const compare = (was: ReactNode[], is: ReactNode[]): boolean => {
    for (let index = 0; index < Math.max(was.length, is.length); index++) {
      path.push(index);
      const a = was[index];
      const b = is[index];
      let same = index < was.length && index < is.length && a === b;
      if (!same && Array.isArray(a) && Array.isArray(b)) same = compare(a, b);
      else if (!same && isValidElement(a) && isValidElement(b)) {
        const x = a as CodeElement;
        const y = b as CodeElement;
        same = alike(x, y) && compare(listOf(x.props.children), listOf(y.props.children));
      }
      if (!same) return false;
      path.pop();
    }
    return true;
  };
  return compare(listOf(previous), listOf(next)) ? null : { path, offset: 0 };
}

/** `children` in stretches of `lines` lines, each ending after a line break.
 *  An element a stretch ends in is closed there and opened again in the next.
 *  With `memo` (what the last call for the same code block made), the
 *  stretches that end before the first change are kept and only the rest is
 *  made again, from the last string before the change; `memo` then holds what
 *  this call made. */
export function lineStretches(children: ReactNode, lines: number, memo?: StretchMemo): CodeStretch[] {
  let stretches: CodeStretch[] = [];
  let starts: ChildPlace[] = [];
  let marks: StretchMark[] = [];
  let resume: ChildPlace | null = null;
  let mark: StretchMark | null = null;
  if (memo && memo.lines === lines) {
    const change = firstChange(memo.children, children);
    if (!change) {
      memo.children = children;
      return memo.stretches;
    }
    let kept = 0;
    while (kept < memo.starts.length && !before(change, memo.starts[kept])) kept++;
    // A stretch is kept when the next one starts before the change.
    stretches = memo.stretches.slice(0, kept);
    starts = memo.starts.slice(0, kept);
    resume = kept > 0 ? memo.starts[kept - 1] : null;
    if (kept === memo.starts.length) {
      // The change is in the last stretch: its walk goes on from the last string at or before it.
      let at = memo.marks.length;
      while (at > 0 && before(change, memo.marks[at - 1].place)) at--;
      if (at > 0) {
        mark = memo.marks[at - 1];
        marks = memo.marks.slice(0, at);
      }
    }
  }
  const open: OpenElement[] = [{ element: null, children: [], cut: false }];
  let count = 0;
  let hash = HASH_SEED;
  // The lists being walked, and where in each.
  const frames: { list: ReactNode[]; index: number; element: boolean }[] = [];

  const opened = ({ type, props }: CodeElement) => {
    hash = fold(Math.imul(hash ^ 2, HASH_PRIME), typeof type === 'string' ? type : '');
    hash = fold(Math.imul(hash ^ 3, HASH_PRIME), typeof props.className === 'string' ? props.className : '');
  };
  const close = (depth: number) => {
    const { element, children: held, cut } = open[depth];
    if (!element || (cut && held.length === 0)) return;
    // The children as one array: a line of many tokens is more of them than
    // a call takes as arguments.
    open[depth - 1].children.push(cut ? cloneElement(element, { children: held }) : element);
  };
  const end = (offset: number) => {
    for (let depth = open.length - 1; depth > 0; depth--) {
      open[depth].cut = true;
      close(depth);
      open[depth] = { element: open[depth].element, children: [], cut: true };
    }
    stretches.push({ children: open[0].children, hash: hash >>> 0 });
    starts.push({ path: frames.map((frame) => frame.index), offset });
    marks = [];
    open[0] = { element: null, children: [], cut: false };
    count = 0;
    hash = HASH_SEED;
    for (const { element } of open) if (element) opened(element);
  };
  const text = (value: string, start: number) => {
    let from = start;
    for (let at = start; at < value.length; at++) {
      const code = value.charCodeAt(at);
      hash = Math.imul(hash ^ code, HASH_PRIME);
      if (code !== 10 || ++count < lines) continue;
      open[open.length - 1].children.push(value.slice(from, at + 1));
      from = at + 1;
      end(from);
    }
    if (from < value.length) open[open.length - 1].children.push(from === 0 ? value : value.slice(from));
  };
  const enter = (node: CodeElement) => {
    open.push({ element: node, children: [], cut: false });
    opened(node);
    frames.push({ list: listOf(node.props.children), index: 0, element: true });
  };

  let offset = 0;
  const place = mark?.place ?? resume;
  frames.push({ list: listOf(children), index: place?.path[0] ?? 0, element: false });
  if (place) {
    // Down to where the walk goes on, the elements on the way open as the walk left them: at a stretch's start as the
    // stretch before left them (end), at a mark with what they held there.
    for (let level = 1; level < place.path.length; level++) {
      const frame = frames[frames.length - 1];
      const node = frame.list[frame.index];
      if (Array.isArray(node)) frames.push({ list: node, index: place.path[level], element: false });
      else {
        const element = node as CodeElement;
        const held = mark?.open[open.length];
        open.push({ element, children: held ? held.children.slice(0, held.length) : [], cut: held?.cut ?? true });
        frames.push({ list: listOf(element.props.children), index: place.path[level], element: true });
      }
    }
    offset = place.offset;
    if (mark) {
      open[0].children = mark.open[0].children.slice(0, mark.open[0].length);
      hash = mark.hash;
      count = mark.count;
    } else for (const { element } of open) if (element) opened(element);
  }
  while (frames.length > 0) {
    const frame = frames[frames.length - 1];
    if (frame.index >= frame.list.length) {
      frames.pop();
      if (frame.element) {
        hash = Math.imul(hash ^ 1, HASH_PRIME);
        close(open.length - 1);
        open.pop();
      }
      if (frames.length > 0) frames[frames.length - 1].index++;
      continue;
    }
    const node = frame.list[frame.index];
    const string = typeof node === 'string' || typeof node === 'number' || typeof node === 'bigint';
    if (string) text(String(node), offset);
    else if (Array.isArray(node)) {
      frames.push({ list: node, index: 0, element: false });
      continue;
    } else if (isValidElement(node)) {
      enter(node as CodeElement);
      continue;
    }
    offset = 0;
    frame.index++;
    // Past a string: a change from here on walks on from here.
    if (string) {
      marks.push({
        place: { path: frames.map((at) => at.index), offset: 0 },
        hash,
        count,
        open: open.map((at) => ({ children: at.children, length: at.children.length, cut: at.cut })),
      });
    }
  }
  if (open[0].children.length > 0 || stretches.length === 0) {
    stretches.push({ children: open[0].children, hash: hash >>> 0 });
  }
  if (memo) Object.assign(memo, { children, lines, stretches, starts, marks });
  return stretches;
}

function ParkedCodeLines({
  parking,
  place,
  className,
  children,
}: {
  parking: BlockParking;
  place: string | null;
  className?: string;
  children?: ReactNode;
}) {
  // Each render remakes only the stretches from the first change on.
  const [memo] = useState<StretchMemo>(() => ({ children: null, lines: 0, stretches: [], starts: [], marks: [] }));
  const stretches = lineStretches(children, STRETCH_LINES, memo);
  const [lines] = useState(() => parking.inner(place));
  const code = useRef<HTMLElement>(null);
  const at = useRef(place);
  // The first and the last block of a holder never park.
  const parks = stretches.length > 2;
  useLayoutEffect(() => {
    lines.attach(parks ? code.current : null);
  }, [lines, parks]);
  useLayoutEffect(() => {
    at.current = place;
    lines.sync();
  });
  useLayoutEffect(() => () => lines.leave(at.current), [lines]);
  // The code's own class is part of what a stretch renders as.
  const mark = (fold(HASH_SEED, className ?? '') >>> 0).toString(36);
  // A stretch kept from the last render keeps its element: React renders it no more.
  const [made] = useState(() => new WeakMap<CodeStretch, { id: string; element: ReactElement }>());
  return (
    <code ref={code} className={className} data-md-lines="">
      {stretches.map((stretch, index) => {
        const id = `${index}.${stretch.hash.toString(36)}.${mark}:0`;
        const known = made.get(stretch);
        if (known?.id === id) return known.element;
        const element = (
          // biome-ignore lint/suspicious/noArrayIndexKey: a stretch is its place in the code.
          <MarkdownBlock key={index} id={id} parking={lines}>
            <span className="markdown-code-lines" {...{ [UNIT_ATTRIBUTE]: id }}>
              {stretch.children}
            </span>
          </MarkdownBlock>
        );
        made.set(stretch, { id, element });
        return element;
      })}
    </code>
  );
}

/** A code block's `code`. In a reply whose blocks park, its lines park too.
 *  `place`: the code block's place in the reply (PLACE_PROP). */
export function MarkdownCodeLines({
  place = null,
  className,
  children,
}: {
  place?: string | null;
  className?: string;
  children?: ReactNode;
}) {
  const parking = useContext(MarkdownBlockParkingContext);
  if (!parking) return <code className={className}>{children}</code>;
  return (
    <ParkedCodeLines parking={parking} place={place} className={className}>
      {children}
    </ParkedCodeLines>
  );
}
