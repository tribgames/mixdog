import { createContext, memo, useContext, useEffect, useLayoutEffect, useMemo, useRef } from 'react';

import type { MarkdownAstRoot } from './markdown-ast';
import { useMarkdownAst } from './MarkdownAstBody';
import { MarkdownBlock } from './markdown-block';
import { type BlockParking, MarkdownBlockParkingContext, UNIT_ATTRIBUTE } from './markdown-block-parking';
import type { MarkdownCopyControl } from './markdown-components';
import {
  isMarkdownPage,
  type MarkdownAstChild,
  type MarkdownPage,
  type MarkdownReplacement,
  type MarkdownUnit,
  NO_REPLACEMENT,
} from './markdown-document';
import type { StreamFadeTimeline } from './markdown-stream-fade';
import { containsFencedCodeMarkdown, MarkdownSourceFallback, usePublishedFallbackCode } from './MarkdownSourceFallback';

const NO_CODE = [] as const;

interface DocumentScope {
  fadeTimeline: StreamFadeTimeline | null;
  copyControl: MarkdownCopyControl;
  parking: BlockParking | null;
  replaced: MarkdownReplacement;
}

// Stays the same object while the reply streams: a new value would reach
// every unit.
const DocumentScopeContext = createContext<DocumentScope | null>(null);

/** Parking knows the unit by its key: the box it measured for it goes when
 *  the unit shows another node, and while the reply grows a held unit stays. */
function useUnitParking(
  parking: BlockParking | null,
  id: string | null,
  node: MarkdownAstChild | null,
  held: boolean
): void {
  const measured = useRef(node);
  useLayoutEffect(() => {
    if (id && measured.current !== node) parking?.release(id);
    measured.current = node;
  });
  useLayoutEffect(() => {
    if (!parking || !id || !held) return;
    parking.hold(id, true);
    return () => parking.hold(id, false);
  }, [parking, id, held]);
  // The unit left the reply, and nothing is kept for its code blocks. They
  // leave in the commit's layout phase, which this cleanup comes after.
  useEffect(
    () => () => {
      if (id) parking?.release(id);
    },
    [parking, id]
  );
}

function UnitBody({ unit, node, scope }: { unit: MarkdownUnit; node: MarkdownAstChild; scope: DocumentScope }) {
  const root = useMemo(() => ({ type: 'root', children: [node] }) as MarkdownAstRoot, [node]);
  return useMarkdownAst(
    root,
    scope.copyControl,
    { timeline: scope.fadeTimeline, offset: unit.base, from: unit.from, end: unit.end },
    scope.parking ? unit.key : null
  );
}

/** Text whose parse is still to land: fenced code shows as source and prose
 *  shows as a height-preserving plain-text fallback while the async parse settles. The code it renders is published for
 *  `unit` (renderedFallbackCode). `replaced`: the replacements of the reply's text so far; while they and where the unit
 *  starts stay, its text only grows. */
function UnitWaiting({
  unit,
  text,
  pending,
  copyControl,
  replaced,
}: {
  unit: MarkdownUnit;
  text: string;
  pending: boolean;
  copyControl: MarkdownCopyControl;
  replaced: number;
}) {
  const fenced = Boolean(text.trim()) && containsFencedCodeMarkdown(text);
  usePublishedFallbackCode(fenced ? null : unit, NO_CODE);
  const marker = pending ? <span hidden data-transcript-pending /> : null;
  if (!text.trim()) return marker;
  if (!fenced) {
    // The blank lines around a block are no lines of it once parsed: kept under `pre-wrap` they drew it a line taller.
    return (
      <p className="markdown-plain">
        {text.replace(/^(?:[ \t]*\r?\n)+/, '').trimEnd()}
        {marker}
      </p>
    );
  }
  return (
    <>
      <MarkdownSourceFallback text={text} copyControl={copyControl} unit={unit} grows={`${unit.from}:${replaced}`} />
      {marker}
    </>
  );
}

const MarkdownDocumentUnit = memo(function MarkdownDocumentUnit({ unit }: { unit: MarkdownUnit }) {
  const scope = useContext(DocumentScopeContext) as DocumentScope;
  const { replaced } = scope;
  // The last parse this slot showed, and the replacements of the reply's text by then.
  const lastBody = useRef<{ unit: MarkdownUnit; replaced: number } | null>(null);
  const lastWaitingText = useRef('');
  const kept = lastBody.current;
  if (unit.node) lastBody.current = { unit, replaced: replaced.count };
  else if (kept && kept.replaced !== replaced.count) {
    // The text was replaced since: a parse of what it replaced shows no more.
    const gone = replaced.count - kept.replaced > 1 || kept.unit.end > replaced.from;
    lastBody.current = gone ? null : { unit: kept.unit, replaced: replaced.count };
    if (gone) lastWaitingText.current = '';
  }
  const bodyUnit = lastBody.current?.unit ?? null;
  const bodyNode = bodyUnit?.node ?? null;
  const text = unit.text ?? '';
  if (!bodyUnit && text.trim()) lastWaitingText.current = text;
  let shownText = text;
  if (!text.trim() && unit.pending) shownText = lastWaitingText.current;
  const { parking, fadeTimeline } = scope;
  const parkingId = bodyUnit ? bodyUnit.key : null;
  useUnitParking(parking, parkingId, bodyNode, bodyUnit?.held ?? false);
  // Text shown as its fallback is on screen: its parse, landing, does not fade it in again.
  const fallbackShown = !bodyNode && Boolean(text.trim());
  useLayoutEffect(() => {
    if (fadeTimeline && fallbackShown)
      fadeTimeline.appear({ from: unit.from, to: unit.end, stretches: [] }, performance.now());
  }, [fadeTimeline, fallbackShown, unit.from, unit.end]);
  // The line breaks a whole parse keeps between blocks are no block: no element of their own, as in a reply read whole,
  // and no box beside a block that parks.
  if (bodyUnit && bodyNode && bodyNode.type !== 'element') {
    return <UnitBody unit={bodyUnit} node={bodyNode} scope={scope} />;
  }
  const empty = !bodyNode && !shownText.trim();
  const pendingAfterBody = !unit.node && unit.pending ? <span hidden data-transcript-pending /> : null;
  const outer = (
    <div
      className="markdown-unit"
      hidden={empty || undefined}
      {...(parking && parkingId ? { [UNIT_ATTRIBUTE]: parkingId } : undefined)}
    >
      {bodyUnit && bodyNode ? (
        <>
          <UnitBody unit={bodyUnit} node={bodyNode} scope={scope} />
          {pendingAfterBody}
        </>
      ) : (
        <UnitWaiting
          unit={unit}
          text={shownText}
          pending={unit.pending ?? false}
          copyControl={scope.copyControl}
          replaced={replaced.count}
        />
      )}
    </div>
  );
  if (!parking) return outer;
  // A block far from the reader can leave the DOM (markdown-block-parking).
  return (
    <MarkdownBlock id={parkingId ?? unit.key} parking={parking}>
      {outer}
    </MarkdownBlock>
  );
});

/** A page adds no element: its units are children of the reply's element. */
function PageItems({ page }: { page: MarkdownPage }) {
  return page.items.map((item) =>
    isMarkdownPage(item) ? (
      <MarkdownDocumentPage key={item.key} page={item} />
    ) : (
      <MarkdownDocumentUnit key={item.slotKey ?? item.key} unit={item} />
    )
  );
}

// Its own pages are this memo too: one page that changes renders alone.
const MarkdownDocumentPage = memo(PageItems);

/** A reply's pages (markdown-document), live or finished alike. `replaced`: the last replacement of a live reply's text. */
export const MarkdownDocumentView = memo(function MarkdownDocumentView({
  root,
  fadeTimeline,
  copyControl,
  replaced = NO_REPLACEMENT,
}: {
  root: MarkdownPage;
  fadeTimeline: StreamFadeTimeline | null;
  copyControl: MarkdownCopyControl;
  replaced?: MarkdownReplacement;
}) {
  const parking = useContext(MarkdownBlockParkingContext);
  const scope = useMemo(
    () => ({ fadeTimeline, copyControl, parking, replaced }),
    [fadeTimeline, copyControl, parking, replaced]
  );
  return (
    <DocumentScopeContext.Provider value={scope}>
      <MarkdownDocumentPage page={root} />
    </DocumentScopeContext.Provider>
  );
});
