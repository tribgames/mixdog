import {
  createElement,
  memo,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';

import type { MarkdownAstRoot } from './markdown-ast';
import { type HeldElements, markdownElements } from './markdown-held-elements';
import { useKeptBlocks } from './markdown-kept-blocks';
import { highlightMentions, MarkdownMentionNamesContext } from './markdown-mentions';
import { markdownComponents, type MarkdownCopyControl } from './markdown-components';
import { applyStreamFade, STREAM_FADE_BOX_TAGS, type StreamFadeTimeline } from './markdown-stream-fade';
import { streamClock } from './stream-clock';

interface FadeProps {
  'data-fade-at'?: number;
  'data-fade-ms'?: number;
  children?: ReactNode;
}

/** The elements placed on their fade: once its fade runs, a later start would restart it on text already showing. */
const placed = new WeakSet<HTMLElement>();

function useFadePlacement(at: number | undefined, ms: number | undefined) {
  const start = Number(at);
  const duration = Number(ms);
  return useCallback(
    (node: HTMLElement | null) => {
      if (!node || !Number.isFinite(start) || placed.has(node)) return;
      placed.add(node);
      const stepped = streamClock.fade(performance.now() - start, duration);
      node.style.setProperty('--mx-fade-delay', `${stepped?.delayMs ?? Math.round(start - performance.now())}ms`);
      if (stepped) node.style.setProperty('--mx-fade-ease', stepped.easing);
      node.style.setProperty('--mx-fade-ms', `${Math.round(duration)}ms`);
    },
    [start, duration]
  );
}

/** One fading stretch of a phrase. */
function StreamFadeWord({ 'data-fade-at': at, 'data-fade-ms': ms, children }: FadeProps) {
  const place = useFadePlacement(at, ms);
  return createElement('mx-fade', { ref: place, 'data-stream-fade': '' }, children);
}

const fadeBoxes = Object.fromEntries(
  STREAM_FADE_BOX_TAGS.map((tag) => [
    tag,
    // biome-ignore lint/correctness/noComponentHookFactories: built once per tag at module load, so each stays the same component
    function StreamFadeBox({ 'data-fade-at': at, 'data-fade-ms': ms, children, ...rest }: FadeProps) {
      const place = useFadePlacement(at, ms);
      return createElement(tag, { ...rest, ref: place }, children);
    },
  ])
);

function useBodyFade(
  body: MarkdownAstRoot,
  fadeTimeline: StreamFadeTimeline | null,
  fadeOffset: number,
  fadeEnd: number | undefined,
  fadeFrom: number
) {
  // Once the last fade it shows ended the body renders again, unwrapped: no
  // wrapper outlives its fade unless its timeline is held. That render reads the fade as ended even when
  // its timer ran early (setTimeout drops the fraction of its delay, and
  // Chromium may run a long timer early): nothing else renders it again.
  const [endedAt, fadeEnded] = useState(0);
  // A held timeline keeps ended wrappers; let go, the body renders again to unwrap them.
  const subscribe = useCallback(
    (listener: () => void) => (fadeTimeline ? fadeTimeline.subscribe(listener) : () => {}),
    [fadeTimeline]
  );
  const heldNow = useCallback(() => fadeTimeline?.held ?? false, [fadeTimeline]);
  const held = useSyncExternalStore(subscribe, heldNow, heldNow);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `held` changes what the timeline wraps
  const fresh = useMemo(
    () =>
      fadeTimeline
        ? applyStreamFade(body, fadeOffset, fadeTimeline, Math.max(performance.now(), endedAt), fadeEnd, fadeFrom)
        : null,
    [body, fadeTimeline, fadeOffset, fadeEnd, fadeFrom, endedAt, held]
  );
  const until = fresh?.until ?? 0;
  // What this tree brings on screen starts fading as it commits; the row
  // stays live while text is still to come on screen or a body shows a fade
  // (useStreamFade).
  const holder = useRef({});
  useLayoutEffect(() => {
    if (!fadeTimeline || !fresh) return;
    fadeTimeline.appear(fresh.appearance, performance.now());
  }, [fadeTimeline, fresh]);
  useLayoutEffect(() => {
    if (!fadeTimeline) return;
    fadeTimeline.show(holder.current, until);
    return () => fadeTimeline.show(holder.current, 0);
  }, [fadeTimeline, until]);
  useEffect(() => {
    if (!until) return;
    const timer = setTimeout(() => fadeEnded(until), Math.max(0, until - performance.now()));
    return () => clearTimeout(timer);
  }, [until]);
  return fresh && fresh.until > 0 ? fresh : null;
}

/** How a body's text fades in: its reply's timeline, where the offsets of its
 *  tree count from in the reply, and the text of the reply it shows [from,
 *  end) (`end`: by default all revealed so far). */
interface MarkdownAstFade {
  timeline: StreamFadeTimeline | null;
  offset: number;
  from: number;
  end: number | undefined;
}

/** `root` as React elements, fading in as `fade` says. `place`: where the
 *  tree is in a reply whose blocks park (null: they do not): each code block
 *  is told its place under it, under which what is parked of its lines is
 *  kept while the block around it is out of the DOM (markdown-code-lines). */
export function useMarkdownAst(
  root: MarkdownAstRoot,
  copyControl: MarkdownCopyControl,
  fade: MarkdownAstFade,
  place: string | null
): ReactNode {
  const mentionNames = useContext(MarkdownMentionNamesContext);
  const body = useMemo(() => (mentionNames ? highlightMentions(root, mentionNames) : root), [root, mentionNames]);
  const shown = useBodyFade(body, fade.timeline, fade.offset, fade.end, fade.from);
  // A body that faded keeps the box components once its fades ended, so
  // unwrapping never remounts its items and rows.
  const boxed = useRef(false);
  if (shown) boxed.current = true;
  const base = markdownComponents(copyControl);
  let components = base;
  if (boxed.current) components = { ...base, ...fadeBoxes };
  if (shown) for (const tag of shown.tags) (components as Record<string, unknown>)[tag] = StreamFadeWord;
  // A body rendered once (a settled reply's) holds nothing; one that renders again holds what it makes from then on, as
  // long as it is made alike. Each fading stretch is a node of its own, so its component is always this one.
  const making = useRef<{ base: object; boxed: boolean; place: string | null; held: HeldElements | null } | null>(null);
  const last = making.current;
  if (last?.base !== base || last.boxed !== boxed.current || last.place !== place || !last.held) {
    making.current = { base, boxed: boxed.current, place, held: last ? new WeakMap() : null };
  }
  return markdownElements(shown?.root ?? body, components, place, making.current?.held ?? null);
}

// A streamed token re-renders the owner while the same parse stays on screen;
// only a newly landed AST rebuilds the element tree.
export default memo(function MarkdownAstBody({
  root,
  copyControl,
  fadeTimeline = null,
  fadeOffset = 0,
  fadeEnd,
}: {
  root: MarkdownAstRoot;
  copyControl: MarkdownCopyControl;
  /** A streamed reply's timeline: its text fades in (markdown-stream-fade). */
  fadeTimeline?: StreamFadeTimeline | null;
  /** Where this body's text starts in the reply. */
  fadeOffset?: number;
  /** Where the text `root` was parsed from ends in the reply (by default all
   *  of it revealed so far). */
  fadeEnd?: number;
}) {
  const body = useMarkdownAst(
    root,
    copyControl,
    { timeline: fadeTimeline, offset: fadeOffset, from: fadeOffset, end: fadeEnd },
    null
  );
  return useKeptBlocks(root, body);
});
