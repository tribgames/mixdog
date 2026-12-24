import { Fragment, type ReactNode, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { t } from './i18n';
import { bindScrollProgress } from './scroll-progress';
import {
  publishSessionRailSlot,
  SESSION_RAIL_DEFAULT_WIDTH,
  SESSION_RAIL_GAP,
  SESSION_RAIL_MAX_WIDTH,
  SESSION_RAIL_MIN_WIDTH,
  type SessionRailFit,
  type SessionRailIncoming,
  sessionRailFit,
  setSessionRailWidth,
  useSessionRailSlot,
  useSessionRailWidth,
} from './session-rail-layout';
import { useSessionRailSectionMenu } from './session-rail-section-menu';
import { SESSION_RAIL_WIDTH_KEY } from './pane-side-dock-model';
import { usePanelWidthDrag } from './pane-side-dock-hooks';
import { useSideViewColumn } from './side-view-drag';
import { SESSION_PART } from './side-view-groups';
import { KeptScroll, SideViewSash, useSideViewSplit } from './side-view-split';
import { useStableEvent } from './use-stable-event';
import { useSidePanelWidth, type WorkbenchSideViewId } from './workbench-side-view-layout';
import './session-rail.css';
import './side-view-parts.css';

/** A view attached under the session sections. */
export interface SidePanelPart {
  id: WorkbenchSideViewId;
  /** `active`: the panel is on screen. */
  render(active: boolean): ReactNode;
}

const NO_PARTS: readonly SidePanelPart[] = [];

const WIDTH_RANGE = { min: SESSION_RAIL_MIN_WIDTH, max: SESSION_RAIL_MAX_WIDTH, initial: SESSION_RAIL_DEFAULT_WIDTH };
/** One arrow press on the resize edge, as the session sidebar's edge moves. */
const WIDTH_STEP = 16;

/** The resize edge's keys: Left widens (the panel grows leftward), Right
 *  narrows, Home and End go to the least and the most. */
export function sessionRailWidthForKey(key: string, width: number): number | null {
  if (key === 'ArrowLeft') return width + WIDTH_STEP;
  if (key === 'ArrowRight') return width - WIDTH_STEP;
  if (key === 'Home') return SESSION_RAIL_MIN_WIDTH;
  if (key === 'End') return SESSION_RAIL_MAX_WIDTH;
  return null;
}

function applyRailDom(aside: HTMLElement | null, covered: boolean, nextWidth: number, nextReserve: number): void {
  const cell = aside?.parentElement;
  if (!aside || !cell || covered) return;
  aside.style.width = `${nextWidth}px`;
  cell.style.setProperty('--session-rail-reserve', `${nextReserve}px`);
  // The panel's whole width: the tab strip ends at its edge, its toggle beside the panel.
  cell.style.setProperty('--session-rail-band', `${nextWidth + SESSION_RAIL_GAP}px`);
  sizeRailNeighbours(cell, null);
}

/** What stands beside the panel sized by itself while the panel's edge is dragged, null giving it back to the cell's
 *  variables: those are every element's of the pane, and one written per frame restyles them all. */
function sizeRailNeighbours(cell: HTMLElement, fit: SessionRailFit | null): void {
  const strip = cell.querySelector<HTMLElement>(':scope > .workspace-tabs-shell');
  if (strip) strip.style.marginRight = fit ? `${fit.width + SESSION_RAIL_GAP}px` : '';
  // The readers of --session-rail-reserve (session-rail.css, desktop/19-studio.css, side-view-parts.css).
  const bare = Boolean(cell.querySelector(':scope > .session-rail[data-sections="none"]'));
  for (const surface of cell.querySelectorAll<HTMLElement>(
    '.pane-conversation-slot > .conversation-persistent-surface > .workspace, .studio-root'
  )) {
    surface.style.paddingRight = fit && !bare ? `${fit.reserve}px` : '';
  }
  for (const layer of cell.querySelectorAll<HTMLElement>(
    ':scope > .pane-surface-stack > .pane-surface-handoff-layer'
  )) {
    layer.style.right = fit && bare ? `${fit.reserve}px` : '';
  }
}

/** The session panel in a pane cell, a band at its right edge from the pane's
 *  top, beside the tab strip and the conversation's reading column
 *  (sessionRailFit), with its resize edge and the body slot the pane's
 *  conversation draws its categories into from the top. It has no title row
 *  of its own: the tab strip's end holds its toggle (pane-dock-toggles.tsx).
 *  A right-click in it lists its sections, so an emptied panel brings them
 *  back. Under them stand the views the user attached, which stay while the
 *  pane shows something that has no sections (a file, a pull request).
 *  Covered by a dock, or with no room beside the conversation, it is
 *  not drawn and gives the conversation nothing, but its body stays as it is
 *  until it shows again. */
export function SessionRailCard({
  leafId,
  sessionId,
  draftId = '',
  width,
  reserve,
  covered = false,
  parts = NO_PARTS,
  incoming,
  onFocusPane,
}: {
  leafId: string;
  /** The session the pane shows: only its conversation draws here. */
  sessionId: string;
  /** The New Task draft the pane shows instead: only its conversation draws here. */
  draftId?: string;
  width: number;
  /** The width the conversation gives up on its right and re-centres left of. */
  reserve: number;
  /** A dock open at the pane's side covers the panel, or the pane has no room for it (paneDockRailLayout). */
  covered?: boolean;
  /** What is attached here, top to bottom. */
  parts?: readonly SidePanelPart[];
  /** During a pane hand-over, the incoming conversation's future panel state. */
  incoming?: SessionRailIncoming;
  /** Present while the pane is not the focused one: a press in the panel selects it, as a press in the dock does. */
  onFocusPane?: () => void;
}) {
  const root = useRef<HTMLElement | null>(null);
  const [body, setBody] = useState<HTMLDivElement | null>(null);
  const hasIncoming = Boolean(incoming);
  const incomingSessionId = incoming?.sessionId ?? '';
  const incomingDraftId = incoming?.draftId ?? '';
  const incomingCovered = incoming?.covered ?? false;
  useLayoutEffect(() => {
    publishSessionRailSlot(leafId, {
      element: body,
      sessionId,
      draftId,
      covered,
      incoming: hasIncoming
        ? { sessionId: incomingSessionId, draftId: incomingDraftId, covered: incomingCovered }
        : undefined,
    });
  }, [leafId, body, sessionId, draftId, covered, hasIncoming, incomingSessionId, incomingDraftId, incomingCovered]);
  useLayoutEffect(() => () => publishSessionRailSlot(leafId, null), [leafId]);
  // Shown again in the commit its conversation shows its rows again (it reads the same slot): a panel laid out before
  // its rows are would clamp its scroll to the empty column.
  const slotCovered = useSessionRailSlot(leafId).covered === true;
  const hidden = covered || slotCovered;
  // The column's position, for its edge fades (session-rail.css).
  useEffect(() => (body && !hidden ? bindScrollProgress(body) : undefined), [body, hidden]);
  // What the conversation gives up on its right (spent in session-rail.css).
  useLayoutEffect(() => {
    const cell = root.current?.parentElement;
    if (!cell || covered) return undefined;
    applyRailDom(root.current, covered, width, reserve);
    return () => {
      cell.style.removeProperty('--session-rail-reserve');
      cell.style.removeProperty('--session-rail-band');
      sizeRailNeighbours(cell, null);
    };
  }, [reserve, width, covered]);
  // Imperative DOM preview during drag keeps width subscribers from re-rendering
  // every frame; the shared store updates once on commit.
  const dragRailWidth = usePanelWidthDrag({
    dockPref: useSessionRailWidth(),
    setDockPref: (next) => setSessionRailWidth(next, false),
    storageKey: SESSION_RAIL_WIDTH_KEY,
    preview: (next) => {
      if (next === null) {
        applyRailDom(root.current, covered, width, reserve);
        return;
      }
      const cell = root.current?.parentElement;
      if (!root.current || !cell || covered) return;
      const cellWidth = cell.clientWidth;
      const fitted = cellWidth > 0 ? sessionRailFit({ cellWidth, railPref: next }) : { width: next, reserve };
      root.current.style.width = `${fitted.width}px`;
      sizeRailNeighbours(cell, fitted);
    },
  });
  const { resizeHandleProps } = useSidePanelWidth({
    side: 'right',
    widthRange: WIDTH_RANGE,
    widthOverride: width,
    onWidthDrag: dragRailWidth,
  });
  const sectionMenu = useSessionRailSectionMenu(root);
  const sections = Boolean(sessionId || draftId);
  const partIds = parts.map((part) => part.id);
  const { sizes, sashProps } = useSideViewSplit(
    root,
    'panel',
    sections ? [SESSION_PART, ...partIds] : partIds,
    !hidden
  );
  const split = parts.length > 0;
  const focus = useStableEvent(() => onFocusPane?.());
  useSideViewColumn(root, { host: 'panel', leafId, open: !hidden, focus });
  // Nothing attached is mounted before the panel first shows.
  const shown = useRef(false);
  if (!hidden) shown.current = true;
  return (
    <aside
      ref={root}
      className="session-rail"
      aria-label={t('Side panel')}
      data-sections={sections ? undefined : 'none'}
      hidden={hidden || undefined}
      style={{ width }}
      onPointerDownCapture={(event) => {
        if (event.button === 0) onFocusPane?.();
      }}
    >
      {/* biome-ignore lint/a11y/useSemanticElements: a focusable, draggable resize handle, not a thematic break; <hr> brings its own border and margins. */}
      <div
        className="workbench-side-panel-resize session-rail-resize"
        role="separator"
        tabIndex={0}
        aria-label={t('Resize side panel')}
        aria-orientation="vertical"
        aria-valuemin={SESSION_RAIL_MIN_WIDTH}
        aria-valuemax={SESSION_RAIL_MAX_WIDTH}
        aria-valuenow={width}
        aria-valuetext={t('{{width}} pixels', { width })}
        onKeyDown={(event) => {
          const next = sessionRailWidthForKey(event.key, width);
          if (next === null) return;
          event.preventDefault();
          setSessionRailWidth(next, true);
        }}
        onDoubleClick={() => setSessionRailWidth(SESSION_RAIL_DEFAULT_WIDTH, true)}
        {...resizeHandleProps}
      />
      <div
        ref={setBody}
        className="session-rail-body"
        hidden={!sections || undefined}
        data-side-part={sections ? SESSION_PART : undefined}
        style={split && sections ? { flexBasis: `${sizes[0]}%` } : undefined}
      />
      <KeptScroll column={root} order={partIds}>
        {parts.map((part, index) => {
          const place = sections ? index + 1 : index;
          return (
            <Fragment key={part.id}>
              {place > 0 && <SideViewSash {...sashProps(place - 1)} />}
              <div
                className="workbench-side-section side-panel-part"
                data-side-part={part.id}
                data-sectioned="true"
                style={{ flexBasis: `${sizes[place]}%` }}
              >
                {shown.current && part.render(!hidden)}
              </div>
            </Fragment>
          );
        })}
      </KeptScroll>
      {sectionMenu}
    </aside>
  );
}
