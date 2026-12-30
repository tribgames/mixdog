import { Columns3, ListTree, Maximize2, MessageSquarePlus, SlidersHorizontal, X } from 'lucide-react';
import {
  type ReactNode,
  type RefObject,
  type SyntheticEvent,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';

import type { DesktopApi } from '../shared/contract';
import { UNSEEN_PAGE_MS } from '../shared/unseen-time';
import { type VisualizePaneView, visualizeProblemLocation } from '../shared/visualize';
import { visualizePaneMarks } from '../shared/visualize-annotations';
import { t } from './i18n';
import { dismissDesktopToast } from './desktop-toasts';
import { useMobileBack } from './mobile-back';
import { SurfaceActiveContext, useSurfaceActive } from './surface-activity';
import { UNSEEN_VIEWER_MS, useInFront, useUnseenRelease, useWatched, useWindowSeen, windowSeen } from './unseen';
import { VisualizeIcon } from './visualize-icon';
import { visualizeCommentKind } from '../shared/visualize-comment-kinds';
import { announceVisualizeCommentMode, useVisualizeFeedbackBridge, VisualizeCommentLayer } from './VisualizeFeedback';
import { startElementPin, useVisualizeInspection, VisualizeElements } from './VisualizeElements';
import { VisualizeTweaksDrawer } from './VisualizeTweaks';
import { useVisualizeTweaksRevision, visualizeTabHasTweaks } from './visualize-tweaks-store';
import { DockHeaderRow } from './pane-dock-chrome';
import { ParkedSurfaceContext } from './side-file-editor-portals';
import { askViewerPlace } from './viewer-place';
import { holdsCommentText, holdsVisualizePages, useVisualizeFrameCap } from './visualize-live-frames';
import { restVisualizeSound, useRestOnLeave, useSeenSound } from './visualize-unseen-sound';
import {
  hasKeptCommentDraft,
  rememberVisualizePage,
  visualizePageKey,
  type VisualizePageLanding,
  visualizePagePicture,
  visualizePageRecord,
} from './visualize-page-memory';
import { keepVisualizePagePicture } from './visualize-page-picture';
import {
  arrivingVisualizeView,
  standVisualizePanel,
  useVisualizeArrivals,
  visualizePanelArrived,
  type VisualizePanelView,
} from './visualize-panel-view';
import { useVisualizeTabsHere } from './visualize-windows';
import { useTabsHere } from './separate/out-parts';
import { releaseVisualizeProposals } from './visualize-feedback-gate';
import { markTabStripFades, scrollTabStripByWheel } from './tab-strip-fades';
import { ScmContextMenu } from './ScmContextMenu';
import { tabCloseItems, useTabMenu } from './tab-close-menu';
import { InlinePaneContent } from './VisualizeInline';
import { useVisualizePanelExtras } from './VisualizePanelExtras';
import { VisualizeSource } from './VisualizeSource';
import { visualizePaneHasSource } from './visualize-source';
import { useVisualizeInlinePane, visualizeInlineDeferred } from './visualize-inline-body';
import {
  activateVisualizeTab,
  allowVisualizeReveal,
  awaitVisualizeStateReady,
  closeVisualizeTab,
  markVisualizePanelHidden,
  markVisualizePanelShown,
  reportVisualizeRender,
  setVisualizePanelOnScreen,
  useVisualizeEmptyReason,
  useVisualizeMissingTarget,
  useVisualizeState,
  useVisualizeUpdatedTabs,
  visualizeHeaderActions,
  visualizePanesStacked,
  visualizeTabTooltip,
} from './visualize-store';
import {
  VISUALIZE_ZOOM_PRESETS,
  visualizeViewerFrame,
  visualizeZoomStyle,
  useImagePaneExtent,
  useImagePaneTouch,
  useViewerZoomOwner,
  useVisualizeZoom,
  useZoomReach,
  visualizeZoomKey,
  visualizeZoomLeft,
} from './visualize-zoom';
import { setVisualizeSoloPane, useVisualizeSoloPane, visualizeSoloStep } from './visualize-solo-pane';
import { useZoomBarVisible, zoomBarAction } from './zoom-bar-pref';
import { ZoomPill } from './ZoomPill';
import { useDragScroll } from './zoom-frame-hooks';
import { stepSnapped, tallPicture } from './zoom-range';
import { naturalSize } from './fitted-picture';
import { emptyStateHost } from './empty-state-host';
import { PaneContent } from './visualize-frame-buffer';
import { isBlankFrame, onceSized } from './visualize-frame-size';
import { useElementWidth } from './visualize-panel-width';
import { RemotePaneContent } from './visualize-remote-pane';
import './visualize.css';

type VisualizeTab = ReturnType<typeof useVisualizeState>['tabs'][number];
type VisualizeZoom = ReturnType<typeof useVisualizeZoom>;

function problemOrigin(tab: VisualizeTab, problem: NonNullable<VisualizeTab['problems']>[number]): string {
  return [
    tab.panes.length > 1 ? tab.panes[problem.pane]?.label : '',
    typeof problem.version === 'number' ? t('kept v{{n}}', { n: problem.version }) : '',
  ]
    .filter(Boolean)
    .join(' ');
}

/** How long a kept body's pages go on, loaded and on screen, before it rests: time to paint once, so they come back whole. */
export const VISUALIZE_REST_MS = 1000;

/** A split-view cell's tooltip: its file name, behind "vN" for a kept version
 *  (and "Live" beside one when comparing), then the full target. */
function visualizePaneTitle(tab: Pick<VisualizeTab, 'compare' | 'panes'>, pane: VisualizePaneView): string {
  let marker = '';
  if (pane.version !== undefined) marker = `v${pane.version}`;
  else if (tab.compare) marker = t('Live');
  return [[marker, pane.label].filter(Boolean).join(' · '), pane.target].join('\n');
}

/** A split pane's hover chip: its file name, behind "vN" for a kept version. */
function visualizePaneChipLabel(pane: Pick<VisualizePaneView, 'label' | 'version'>): string {
  return pane.version === undefined ? pane.label : `v${pane.version} · ${pane.label}`;
}

type VisualizePaneContentInput = Parameters<typeof visualizePaneContent>[0];

/** An inline pane whose source the snapshot left out: drawn as usual once read. */
function DeferredInlinePane(props: VisualizePaneContentInput) {
  const { pane, error, retry } = useVisualizeInlinePane(props.pane, {
    sessionId: props.sessionId,
    tabId: props.shown.id,
    revision: props.shown.revision,
    index: props.index,
  });
  if (error || !pane)
    return (
      <div className="visualize-empty mx-empty-state" ref={emptyStateHost}>
        {error ? (
          <>
            {error}
            <button
              type="button"
              className="mx-button"
              onClick={(event) => {
                // A split's cell shows its pane alone on a click; Retry only retries.
                event.stopPropagation();
                retry();
              }}
            >
              {t('Retry')}
            </button>
          </>
        ) : (
          t('Loading…')
        )}
      </div>
    );
  return <>{visualizePaneContent({ ...props, pane }).content}</>;
}

/** Key identifying one pane instance for remote document page-image fallback. */
function remoteDocumentPaneKey(sessionId: string, tab: Pick<VisualizeTab, 'id' | 'revision'>, index: number): string {
  return `${sessionId}\0${tab.id}\0${tab.revision}\0${index}`;
}

/** Whether a pane currently renders via `<RemoteDocumentPages>` (rasterized page
 *  images) rather than Chromium's built-in document viewer iframe. */
function drawsDocumentAsPageImages(
  pane: VisualizePaneView,
  remoteSource: DesktopApi['visualizePaneSource'],
  pagesFailed: ReadonlySet<string>,
  paneKey: string
): boolean {
  return (
    Boolean(remoteSource) &&
    (pane.kind === 'pdf' || pane.kind === 'document') &&
    !pane.inline &&
    Boolean(window.mixdogDesktop?.visualizePanePages) &&
    !pagesFailed.has(paneKey)
  );
}

/** What one pane of a kept tab shows, and whether its frame is double-buffered. */
function visualizePaneContent({
  sessionId,
  shown,
  pane,
  index,
  live,
  sourceOn,
  remoteSource,
  asPageImages,
  onPagesUnavailable,
  onReady,
  onPlaced,
}: {
  sessionId: string;
  shown: VisualizeTab;
  pane: VisualizePaneView;
  index: number;
  live: boolean;
  sourceOn: boolean;
  remoteSource: DesktopApi['visualizePaneSource'];
  asPageImages: boolean;
  onPagesUnavailable(): void;
  onReady?(revision: number): void;
  onPlaced?(): void;
}): { content: ReactNode; buffered: boolean; showSource: boolean; viewerFrame: boolean } {
  const showSource = live && sourceOn && visualizePaneHasSource(pane);
  if (live && shown.missing) {
    // Desktop and paired device alike: the host reloads the tab (a new
    // revision) as soon as the file is back.
    return {
      content: (
        <div className="visualize-empty mx-empty-state" ref={emptyStateHost} role="status">
          {t('This file was removed. The tab reloads when it is back.')}
        </div>
      ),
      buffered: false,
      showSource,
      viewerFrame: false,
    };
  }
  if (!live && shown.missing && pane.kind === 'image' && pane.version === undefined) {
    // A hidden kept tab's removed live image must not keep an <img> mounted or
    // re-fetch its remote blob until the host reloads a new revision.
    return {
      content: null,
      buffered: false,
      showSource,
      viewerFrame: false,
    };
  }
  if (visualizeInlineDeferred(pane)) {
    // A paired device's snapshot left the source out: it is read now that the pane shows.
    return {
      content: (
        <DeferredInlinePane
          sessionId={sessionId}
          shown={shown}
          pane={pane}
          index={index}
          live={live}
          sourceOn={sourceOn}
          remoteSource={remoteSource}
          asPageImages={asPageImages}
          onPagesUnavailable={onPagesUnavailable}
          onReady={onReady}
          onPlaced={onPlaced}
        />
      ),
      buffered: false,
      showSource,
      viewerFrame: false,
    };
  }
  if (showSource) {
    return {
      content: <VisualizeSource pane={pane} sessionId={sessionId} tabId={shown.id} index={index} />,
      buffered: false,
      showSource,
      viewerFrame: false,
    };
  }
  if (pane.kind === 'inline') {
    // Inline content travels in the tab state (host and remote
    // alike) and renders here in the same dead sandbox.
    return {
      content: (
        <InlinePaneContent
          pane={pane}
          pageKey={visualizePageKey(sessionId, shown.id, index, pane)}
          onRendered={(error) => reportVisualizeRender(sessionId, shown.id, index, pane.renderId, error)}
        />
      ),
      buffered: false,
      showSource,
      viewerFrame: false,
    };
  }
  if (remoteSource) {
    // A page keeps its frame until the new revision's page is
    // read (unchanged content: no reload at all).
    const buffered = pane.kind === 'html' && !pane.inline;
    return {
      content: (
        <RemotePaneContent
          pane={pane}
          sessionId={sessionId}
          tabId={shown.id}
          index={index}
          revision={buffered ? shown.revision : 0}
          load={remoteSource}
          networkAllowed={shown.networkAllowed === true}
          marks={visualizePaneMarks(shown.annotations, index)}
          asPages={asPageImages}
          onPagesUnavailable={onPagesUnavailable}
          onPlaced={onPlaced}
          live={live}
        />
      ),
      buffered,
      showSource,
      viewerFrame: visualizeViewerFrame(pane.kind, asPageImages),
    };
  }
  // Pane frames double-buffer a reload, so the cell survives it.
  return {
    content: (
      <PaneContent
        pane={pane}
        revision={shown.revision}
        networkAllowed={shown.networkAllowed === true}
        onReady={onReady}
        memory={{ pane: `${sessionId}\0${shown.id}\0${index}`, onPlaced }}
      />
    ),
    buffered: pane.kind === 'html' || pane.kind === 'pdf' || pane.kind === 'document',
    showSource,
    viewerFrame: visualizeViewerFrame(pane.kind, false),
  };
}

/** How long a page may take to load before it is shown, or rests, however far it got: a frame's own reveal gives up then
 *  too. Out of sight it is not loading yet (visualize-frame-size.ts). */
const PAGE_LOAD_MS = 8_000;

/** The page as it was last seen, over its frame until that has painted at its place: the kept picture, else the card's. */
function VisualizeLastPicture({
  pageKey,
  card,
  onGiveUp,
}: {
  pageKey: string;
  card: string | undefined;
  onGiveUp(): void;
}) {
  const [kept] = useState(() => visualizePagePicture(pageKey));
  const picture = kept ?? card;
  const giveUp = useRef(onGiveUp);
  giveUp.current = onGiveUp;
  const cover = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!cover.current) return undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const unwatch = onceSized(cover.current, () => {
      timer = setTimeout(() => giveUp.current(), PAGE_LOAD_MS);
    });
    return () => {
      unwatch();
      clearTimeout(timer);
    };
  }, []);
  return (
    <div ref={cover} className="visualize-last-picture" aria-hidden="true">
      {picture ? <img src={picture} alt="" draggable={false} decoding="sync" /> : null}
    </div>
  );
}

/** One pane of a kept tab: its content plus the split's name chip and enlarge button. */
function VisualizePaneCell({
  sessionId,
  shown,
  pane,
  index,
  live,
  inFront,
  panelActive,
  solo,
  content,
  showSource,
  viewerFrame,
  commenting,
  zoom,
  showSolo,
  returning,
  arriving,
  rested,
  onPlaced,
}: {
  sessionId: string;
  shown: VisualizeTab;
  pane: VisualizePaneView;
  index: number;
  live: boolean;
  /** Its tab is what the panel shows, and the panel is in front. */
  inFront: boolean;
  panelActive: boolean;
  solo: number | null;
  content: ReactNode;
  showSource: boolean;
  viewerFrame: boolean;
  commenting: boolean;
  zoom: VisualizeZoom;
  showSolo(index: number | null): void;
  /** Its page was let go and is not back at its place yet. */
  returning: boolean;
  /** The panel is back in sight, and its pages have not drawn there yet. */
  arriving: boolean;
  /** What nobody sees of its tab rests. */
  rested: boolean;
  onPlaced(): void;
}) {
  // In the split, a click on a pane shows it alone — not while
  // commenting or reading source, and not on media (their controls
  // take clicks); the hover name chip works for every pane.
  const split = shown.panes.length > 1 && solo === null;
  const clickToSolo = split && !commenting && !showSource && pane.kind !== 'audio' && pane.kind !== 'video';
  // A shown image takes its own touches (pinch, pan, double tap) and the
  // mouse's drag; while commenting the comment layer has them.
  const [paneContent, setPaneContent] = useState<HTMLDivElement | null>(null);
  const cell = useRef<HTMLDivElement>(null);
  const watched = useWatched(cell);
  const inWindow = useWindowSeen();
  const paneInFront = inFront && (solo === null || solo === index);
  const inSight = paneInFront || watched;
  useSeenSound(paneContent, (paneInFront && inWindow) || watched);
  const pageKey = visualizePageKey(sessionId, shown.id, index, pane);
  const paneScale = viewerFrame ? 1 : visualizeZoomLeft(sessionId, shown.id);
  // The pane's own scroll around a zoomed page or picture. A picture has no size to scroll over before it has loaded, and
  // until then what the pane says of its scroll is not the user's.
  const putBack = useRef(visualizePageRecord(pageKey));
  const placeScroll = (area: HTMLElement) => {
    if (!putBack.current) return;
    area.scrollLeft = putBack.current.left;
    area.scrollTop = putBack.current.top;
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: put back once, as the pane is made
  useLayoutEffect(() => {
    if (!paneContent) return;
    placeScroll(paneContent);
    if (pane.kind !== 'image') putBack.current = undefined;
  }, [paneContent]);
  // Its picture is taken as the pointer leaves the page, on its way to whatever hides it.
  const keepPicture = () => {
    const frame = pane.kind === 'html' && live && !commenting ? paneContent?.querySelector('iframe') : null;
    if (frame && paneContent) void keepVisualizePagePicture(pageKey, frame, paneContent);
  };
  const picture = live && !showSource && pane.kind === 'image';
  const touchZoom = picture && !commenting;
  useImagePaneTouch(paneContent, touchZoom, zoom);
  useImagePaneExtent(paneContent, picture);
  const drag = useDragScroll(touchZoom);
  useViewerZoomOwner(
    paneContent,
    live && panelActive && !showSource && (solo === null || solo === index) && viewerFrame
  );
  const aloneLabel = `${visualizePaneChipLabel(pane)} — ${t('Show alone')}`;
  const showAlone = (event: { stopPropagation(): void }) => {
    event.stopPropagation();
    showSolo(index);
  };
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions lint/a11y/useKeyWithClickEvents: a pointer shortcut; the name chip is the keyboard path
    <div
      ref={cell}
      className={`visualize-pane-cell${solo === index ? ' is-solo' : ''}${clickToSolo ? ' is-zoomable' : ''}`}
      data-visualize-pane={index}
      data-unseen={inSight ? undefined : rested ? 'resting' : ''}
      inert={solo !== null && solo !== index && !watched}
      title={split ? visualizePaneTitle(shown, pane) : undefined}
      onClick={clickToSolo ? () => showSolo(index) : undefined}
      onPointerLeave={keepPicture}
    >
      {split ? (
        <button type="button" className="visualize-pane-chip" aria-label={aloneLabel} onClick={showAlone}>
          {visualizePaneChipLabel(pane)}
        </button>
      ) : null}
      {split ? (
        // Phone only (CSS): taps go into the page or video, so the cell needs its own always-visible button.
        <button type="button" className="visualize-pane-enlarge" aria-label={aloneLabel} onClick={showAlone}>
          <Maximize2 size={16} aria-hidden="true" />
        </button>
      ) : null}
      <div
        ref={setPaneContent}
        className="visualize-pane-content"
        {...drag}
        onLoadCapture={(event) => {
          const image = event.target as HTMLImageElement;
          if (image.tagName !== 'IMG') return;
          // Set at once, not on the next render: the place below is in the layout it gives.
          image.toggleAttribute('data-tall', tallPicture(naturalSize(image)));
          placeScroll(event.currentTarget);
          putBack.current = undefined;
        }}
        data-touch-zoom={touchZoom ? '' : undefined}
        onScroll={(event) => {
          const { target, currentTarget } = event;
          if (target !== currentTarget || putBack.current) return;
          rememberVisualizePage(pageKey, { left: currentTarget.scrollLeft, top: currentTarget.scrollTop });
        }}
      >
        <div className="visualize-zoom-layer" style={visualizeZoomStyle(paneScale, pane.kind)}>
          <SurfaceActiveContext.Provider value={paneInFront}>{content}</SurfaceActiveContext.Provider>
        </div>
        {live && visualizeCommentKind(pane.kind) && !showSource && (
          <VisualizeCommentLayer
            sessionId={sessionId}
            tab={shown}
            pane={pane}
            index={index}
            comment={commenting}
            active={panelActive && live && (solo === null || solo === index)}
          />
        )}
      </div>
      {live && (returning || (arriving && (pane.kind === 'html' || visualizePagePicture(pageKey) !== undefined))) ? (
        <VisualizeLastPicture
          key={pageKey}
          pageKey={pageKey}
          card={returning && pane.kind === 'html' ? shown.thumbnail : undefined}
          onGiveUp={onPlaced}
        />
      ) : null}
    </div>
  );
}

function problemCountLabel(count: number): string {
  return count === 1 ? t('1 error') : t('{{count}} errors', { count });
}

/** The header's tab strip, or the plain title while there are no tabs. */
function VisualizeTabStrip({
  sessionId,
  tabs,
  activeId,
  wantedId,
  strip,
  updated,
  problemsOpen,
  onToggleProblems,
}: {
  sessionId: string;
  tabs: readonly VisualizeTab[];
  activeId: string | undefined;
  /** The session's own selected tab, also while the panel still shows another or names a gone file. */
  wantedId: string | undefined;
  strip: RefObject<HTMLDivElement | null>;
  updated: ReadonlySet<string>;
  problemsOpen: string;
  onToggleProblems(id: string, selected: boolean): void;
}) {
  const ids = tabs.map((tab) => tab.id);
  const { menu, closeMenu, tabMenuProps } = useTabMenu(ids);
  if (!tabs.length) return <span className="dock-header-title">{t('Visualize')}</span>;
  const list = (
    <div
      ref={strip}
      className="visualize-tabs"
      role="tablist"
      aria-label={t('Visualize')}
      onScroll={(event) => markTabStripFades(event.currentTarget)}
      onWheel={scrollTabStripByWheel}
    >
      {tabs.map((candidate) => {
        const selected = candidate.id === activeId;
        return (
          <div
            key={candidate.id}
            className={`browser-tab dock-header-chip${selected ? ' is-active' : ''}`}
            data-visualize-tab-id={candidate.id}
            {...tabMenuProps(candidate.id, candidate.label)}
          >
            <button
              type="button"
              role="tab"
              aria-selected={selected}
              className="browser-tab-select"
              title={visualizeTabTooltip(candidate)}
              onClick={() => activateVisualizeTab(sessionId, candidate.id)}
            >
              <VisualizeIcon size={14} aria-hidden="true" />
              <span>{candidate.label}</span>
              {updated.has(candidate.id) && !selected ? (
                <span className="visualize-tab-updated" role="img" aria-label={t('Updated')} title={t('Updated')} />
              ) : null}
            </button>
            {candidate.problems?.length ? (
              <button
                type="button"
                className="visualize-problem-badge"
                aria-expanded={selected && problemsOpen === candidate.id}
                title={t('Page problems')}
                onClick={() => onToggleProblems(candidate.id, selected)}
              >
                {problemCountLabel(candidate.problems.length)}
              </button>
            ) : null}
            <button
              type="button"
              className="browser-tab-close"
              aria-label={t('Close tab')}
              data-tooltip={t('Close tab')}
              onClick={() => closeVisualizeTab(sessionId, candidate.id)}
            >
              <X size={16} aria-hidden="true" />
            </button>
          </div>
        );
      })}
    </div>
  );
  const closeTabs = (closing: readonly string[], show?: string) => {
    if (show) activateVisualizeTab(sessionId, show);
    for (const id of closing) closeVisualizeTab(sessionId, id);
  };
  return (
    <>
      {list}
      <ScmContextMenu
        state={menu && { ...menu, items: tabCloseItems({ ids, id: menu.id, activeId: wantedId }, closeTabs) }}
        onClose={closeMenu}
      />
    </>
  );
}

/** The expanded page-problem list of the active tab. */
function VisualizeProblemList({ tab }: { tab: VisualizeTab }) {
  return (
    <ul className="visualize-problems" aria-label={t('Page problems')}>
      {(tab.problems ?? []).map((problem) => {
        const where = visualizeProblemLocation(problem);
        const origin = problemOrigin(tab, problem);
        return (
          <li key={`${problem.pane}:${problem.kind}:${problem.source}:${problem.line}:${problem.message}`}>
            {origin ? <span className="visualize-problem-origin">{origin}</span> : null}
            <span className="visualize-problem-kind">{problem.kind}</span>
            <span className="visualize-problem-message">{problem.message}</span>
            {where ? <code className="visualize-problem-source">{where}</code> : null}
            {problem.count > 1 ? <span className="visualize-problem-count">×{problem.count}</span> : null}
          </li>
        );
      })}
    </ul>
  );
}

/** The zoom pill; a split tab leads it with its view switch: ⫼ shows every
 *  pane side by side, a number shows that pane alone (←/→ step, Esc returns).
 *  The shown view reads pressed. */
function VisualizeZoomPill({
  tab,
  solo,
  panel,
  zoom: { scale, setScale, reach },
  zoomable,
  showSolo,
}: {
  tab: VisualizeTab | null;
  solo: number | null;
  panel: HTMLElement | null;
  zoom: VisualizeZoom;
  /** A shown pane takes the zoom; else only the view switch shows. */
  zoomable: boolean;
  showSolo(index: number | null): void;
}) {
  const panes = tab && tab.panes.length > 1 ? tab.panes : [];
  const { range, byWidth } = useZoomReach(panel, reach);
  return (
    <ZoomPill
      before={
        panes.length ? (
          <>
            <button
              type="button"
              className="browser-zoom-step visualize-view-pick"
              aria-pressed={solo === null}
              aria-label={t('Side by side')}
              data-tooltip={t('Side by side (Esc)')}
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => showSolo(null)}
            >
              <Columns3 size={14} aria-hidden="true" />
            </button>
            {panes.map((pane, index) => {
              // The cell tooltip's first line: "vN" or "Live" when comparing, then the name.
              const name = `${index + 1} · ${visualizePaneTitle(tab as VisualizeTab, pane).split('\n')[0]}`;
              return (
                <button
                  // biome-ignore lint/suspicious/noArrayIndexKey: panes are positional (pane N is the Nth file), never reordered.
                  key={index}
                  type="button"
                  className="browser-zoom-step visualize-view-pick"
                  data-pane={index}
                  aria-pressed={solo === index}
                  aria-label={`${name} — ${t('Show alone')}`}
                  data-tooltip={name}
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => showSolo(index)}
                >
                  {index + 1}
                </button>
              );
            })}
          </>
        ) : undefined
      }
      steps={zoomable}
      level={scale}
      range={range}
      presets={VISUALIZE_ZOOM_PRESETS}
      step={(current, direction) => stepSnapped(current, direction, reach().range)}
      onChange={setScale}
      lead={{
        label: byWidth ? t('Fit width') : t('Fit to window'),
        checked: scale === 1,
        onSelect: () => setScale(1),
      }}
    />
  );
}

/** The tab strip's ref; keeps the selected tab in view when the strip scrolls,
 *  also once the strip has its final width (the panel opening or being resized
 *  narrows it). The run changes width with the strip and with the tab count. */
function useVisualizeStripReveal(active: boolean, tabId: string, stripTabs: number) {
  const strip = useRef<HTMLDivElement>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the tab count is a trigger (a closed tab narrows the run)
  useEffect(() => {
    const element = strip.current;
    if (!active || !element) return;
    const reveal = () => {
      // The whole chip (its badge and close button too), not just the label.
      if (tabId) {
        element
          .querySelector<HTMLElement>('.browser-tab.is-active')
          ?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      }
      markTabStripFades(element);
    };
    reveal();
    const observer = new ResizeObserver(reveal);
    observer.observe(element);
    return () => observer.disconnect();
  }, [active, tabId, stripTabs]);
  return strip;
}

/** Tells the main process the size of the panel's content while the panel is
 *  shown, so the agent's off-screen inspect / check lay pages out at it. */
function useReportPanelSize(element: HTMLElement | null, active: boolean) {
  useEffect(() => {
    const report = window.mixdogDesktop?.visualizePanelSize;
    if (!active || !element || !report || typeof ResizeObserver === 'undefined') return;
    let lastW = 0;
    let lastH = 0;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const send = (box: { width: number; height: number }) => {
      const width = Math.round(box.width);
      const height = Math.round(box.height);
      if (width < 1 || height < 1 || (width === lastW && height === lastH)) return;
      lastW = width;
      lastH = height;
      void report({ width, height }).catch(() => undefined);
    };
    send(element.getBoundingClientRect());
    const observer = new ResizeObserver((entries) => {
      const box = entries.at(-1)?.contentRect;
      if (!box) return;
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        send(box);
      }, 120);
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
      if (timer !== null) clearTimeout(timer);
    };
  }, [element, active]);
}

/** Comment mode: off by default and per session; Esc or the toggle ends it.
 *  `commenting` is the mode on a tab with something to comment on; the toolbar
 *  action is there only for such a tab. */
function useVisualizeCommentMode(
  sessionId: string,
  tab: VisualizeTab | null,
  body: HTMLDivElement | null,
  onScreen: boolean
) {
  const [comment, setComment] = useState(false);
  useEffect(() => setComment(arrivingVisualizeView(sessionId)?.comment === true), [sessionId]);
  // A comment left half-written on this tab's page is still open on it.
  const tabId = tab?.id ?? '';
  useEffect(() => {
    if (tabId && hasKeptCommentDraft(sessionId, tabId)) setComment(true);
  }, [sessionId, tabId]);
  const commentKinds = (tab?.panes ?? []).filter((pane) => visualizeCommentKind(pane.kind)).map((pane) => pane.kind);
  const commentable = commentKinds.length > 0;
  // The mode explains itself once, as a toast that goes with the mode and the panel; no bar stays under the header.
  const commenting = comment && commentable;
  // biome-ignore lint/correctness/useExhaustiveDependencies: turning the mode on is the trigger
  useEffect(() => {
    if (!commenting || !onScreen) return undefined;
    const notice = announceVisualizeCommentMode(commentKinds);
    return () => dismissDesktopToast(notice);
  }, [commenting, onScreen]);
  useVisualizeFeedbackBridge({ sessionId, tab, body, comment: commenting, setComment });
  const commentAction = commentable
    ? [
        {
          id: 'comment',
          label: t('Comment'),
          icon: MessageSquarePlus,
          inline: true,
          checked: comment,
          onSelect: () => setComment(!comment),
        },
      ]
    : [];
  return { commenting, setComment, commentAction };
}

/** The Elements outline and the Tweaks drawer of the active tab, with their
 *  toolbar actions. */
function useVisualizeDrawers(sessionId: string, tab: VisualizeTab | null, body: HTMLDivElement | null) {
  const tabId = tab?.id ?? '';
  // Elements: the active HTML tab read as an outline, interactive elements and
  // layout findings; the findings count shows in the open view's heading.
  const [elementsOpen, setElementsOpen] = useState(false);
  const inspection = useVisualizeInspection({ body, tab, enabled: elementsOpen });
  const hasHtml = Boolean(tab?.panes.some((pane) => pane.kind === 'html'));
  const elementsAction = hasHtml
    ? [
        {
          id: 'elements',
          label: t('Elements'),
          icon: ListTree,
          checked: elementsOpen,
          checkbox: true,
          onSelect: () => {
            if (!elementsOpen) inspection.refresh();
            setElementsOpen(!elementsOpen);
          },
        },
      ]
    : [];

  // Tweaks: a toolbar button only while the active tab's page declares some;
  // it opens the controls drawer under the toolbar.
  useVisualizeTweaksRevision();
  const [tweaksOpen, setTweaksOpen] = useState(false);
  // A drawer or outline the user opened belongs to that tab: another tab starts clean.
  useEffect(() => {
    const arrived = arrivingVisualizeView(sessionId, tabId);
    setTweaksOpen(arrived?.tweaks === true);
    setElementsOpen(arrived?.elements === true);
  }, [sessionId, tabId]);
  const hasTweaks = tab ? visualizeTabHasTweaks(sessionId, tab) : false;
  const tweaksAction = hasTweaks
    ? [
        {
          id: 'tweaks',
          label: t('Tweaks'),
          icon: SlidersHorizontal,
          checked: tweaksOpen,
          checkbox: true,
          onSelect: () => setTweaksOpen(!tweaksOpen),
        },
      ]
    : [];
  return {
    elementsOpen,
    setElementsOpen,
    inspection,
    hasHtml,
    elementsAction,
    tweaksOpen,
    setTweaksOpen,
    hasTweaks,
    tweaksAction,
  };
}

/** While one pane is shown alone: ←/→ step through the panes, Esc returns to
 *  the split (comment mode keeps Esc for itself: it passes `active` false).
 *  Typing never switches. */
function useVisualizeSoloKeys({
  active,
  solo,
  sessionId,
  tabId,
  paneCount,
}: {
  active: boolean;
  solo: number | null;
  sessionId: string;
  tabId: string;
  paneCount: number;
}) {
  useMobileBack(active && solo !== null, () => setVisualizeSoloPane(sessionId, tabId, null));
  useEffect(() => {
    if (!active || solo === null) return undefined;
    const onKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey) return;
      const target = event.target as HTMLElement | null;
      if (target?.closest('input, textarea, select, [contenteditable="true"]')) return;
      if (event.key === 'Escape') setVisualizeSoloPane(sessionId, tabId, null);
      else if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
        setVisualizeSoloPane(sessionId, tabId, visualizeSoloStep(solo, paneCount, event.key === 'ArrowLeft' ? -1 : 1));
      } else return;
      event.preventDefault();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [active, solo, sessionId, tabId, paneCount]);
}

/** Whether what nobody sees of a body rests, while there is any (`unseen`): out of the pane's clip its pages get no frames,
 *  and the browser itself lets their timers run once a second, so they cost next to nothing. It rests once every page
 *  started in it has loaded and had its time to paint, or takes too long to, and each later load starts that over. `restingTabs` tells the pane
 *  which tabs do as a whole, being `kept` (useShownTab). A paired device's page loads before it is there (`remote`): it is
 *  once its pane says so (`onPlaced`). */
function useBodyRest({
  id,
  unseen,
  kept,
  remote,
  revision,
  restingTabs,
}: {
  id: string;
  unseen: boolean;
  kept: boolean;
  remote: boolean;
  revision: number;
  restingTabs: Set<string>;
}) {
  const body = useRef<HTMLDivElement | null>(null);
  const [loadedFrames] = useState(() => new WeakSet<Element>());
  const [loads, setLoads] = useState(0);
  const [rested, setRested] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a load or a new revision paints before it rests again
  useEffect(() => {
    if (!unseen) return undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const wait = () => {
      clearTimeout(timer);
      if (!windowSeen()) return;
      timer = setTimeout(() => {
        const frames = [...(body.current?.querySelectorAll('iframe') ?? [])];
        if (frames.every((frame) => isBlankFrame(frame) || loadedFrames.has(frame))) setRested(true);
        else timer = setTimeout(() => setRested(true), PAGE_LOAD_MS - VISUALIZE_REST_MS);
      }, VISUALIZE_REST_MS);
    };
    wait();
    document.addEventListener('visibilitychange', wait);
    return () => {
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', wait);
      setRested(false);
    };
  }, [unseen, revision, loads]);
  const onLoadCapture = useCallback(
    (event: SyntheticEvent) => {
      const frame = event.target as Element;
      if (frame.tagName !== 'IFRAME' || isBlankFrame(frame)) return;
      if (!remote || !frame.matches('[data-visualize-page]')) loadedFrames.add(frame);
      setLoads((count) => count + 1);
    },
    [loadedFrames, remote]
  );
  const onPlaced = useCallback(
    (index: number) => {
      if (!remote) return;
      const pages = body.current?.querySelectorAll(
        `[data-visualize-pane="${index}"] iframe[data-visualize-page]:not(.visualize-frame-pending)`
      );
      for (const page of pages ?? []) loadedFrames.add(page);
      setLoads((count) => count + 1);
    },
    [loadedFrames, remote]
  );
  const resting = kept && rested;
  useLayoutEffect(() => {
    if (!resting) return undefined;
    restingTabs.add(id);
    return () => void restingTabs.delete(id);
  }, [id, resting, restingTabs]);
  return { body, rested, onLoadCapture, onPlaced };
}

/** Notes where the document viewers of an unseen tab stand; whether one of them could not be put back there. */
function leaveViewers(sessionId: string, shown: VisualizeTab, body: HTMLElement | null): boolean | Promise<boolean> {
  const viewers = shown.panes.flatMap((pane, index) => {
    const frame = body?.querySelector<HTMLIFrameElement>(
      `[data-visualize-pane="${index}"] iframe.visualize-document-frame:not(.visualize-frame-pending)`
    );
    return frame ? [{ key: visualizePageKey(sessionId, shown.id, index, pane), frame }] : [];
  });
  if (!viewers.length) return false;
  return Promise.all(viewers.map(({ frame }) => askViewerPlace(frame))).then((places) => {
    if (places.includes(null)) return true;
    places.forEach((viewer, at) => {
      if (viewer) rememberVisualizePage(viewers[at].key, { viewer });
    });
    return false;
  });
}

/** One kept tab body: reports `action: 'ready'` over IPC once every desktop
 *  buffered pane frame has loaded or swapped to `shown.revision`. */
function VisualizeTabBody({
  sessionId,
  shown,
  live,
  waking,
  restingTabs,
  unload,
  panelActive,
  bodyWidth,
  setBody,
  sourceOn,
  remoteSource,
  pagesFailed,
  onPagesUnavailable,
  commenting,
  zoom,
  showSolo,
}: {
  sessionId: string;
  shown: VisualizeTab;
  live: boolean;
  /** About to be shown: still under the shown body, drawing again. */
  waking: boolean;
  restingTabs: Set<string>;
  /** Lets go of the pages of the tab (useKeptTabs). */
  unload(id: string): void;
  panelActive: boolean;
  bodyWidth: number;
  setBody(element: HTMLDivElement | null): void;
  sourceOn: boolean;
  remoteSource: DesktopApi['visualizePaneSource'];
  pagesFailed: ReadonlySet<string>;
  onPagesUnavailable(paneKey: string): void;
  commenting: boolean;
  zoom: VisualizeZoom;
  showSolo(index: number | null): void;
}) {
  const shownCount = shown.panes.length;
  // Kept, it is laid out as it is shown: what loads in it meanwhile finds its size.
  const wantedSolo = useVisualizeSoloPane(sessionId, shown.id, shownCount);
  const kept = !live && !waking;
  const onScreen = useSurfaceActive();
  const {
    body,
    rested,
    onLoadCapture,
    onPlaced: pagePlaced,
  } = useBodyRest({
    id: shown.id,
    unseen: kept || !onScreen || wantedSolo !== null,
    kept,
    remote: Boolean(remoteSource),
    revision: shown.revision,
    restingTabs,
  });
  const soloShown = useWaking(
    String(wantedSolo ?? ''),
    (before) => rested && !kept && onScreen && Number(before) < shownCount
  );
  const solo = soloShown.shown === '' ? null : Number(soloShown.shown);
  const arriving = useWaking(String(onScreen), () => onScreen && live).waking;
  const stacked = visualizePanesStacked(bodyWidth, solo === null ? shownCount : 1);
  const readyRevisions = useRef<Map<number, number>>(new Map());
  const reportedRevision = useRef<string | null>(null);
  const latest = useRef({
    sessionId,
    tabId: shown.id,
    revision: shown.revision,
    live,
    remote: Boolean(remoteSource),
    bufferedIndices: [] as number[],
    covered: false,
  });

  const maybeReportReady = useCallback(() => {
    const { sessionId: sid, tabId, revision, live: isLive, remote, bufferedIndices, covered } = latest.current;
    if (!isLive) {
      reportedRevision.current = null;
      return;
    }
    if (remote || covered || !bufferedIndices.length) return;
    const key = `${sid}\0${tabId}\0${revision}`;
    if (reportedRevision.current === key) return;
    if (!bufferedIndices.every((idx) => readyRevisions.current.get(idx) === revision)) return;
    reportedRevision.current = key;
    void window.mixdogDesktop
      ?.visualizeCommand?.({ sessionId: sid, tabId, action: 'ready', revision })
      ?.catch(() => {});
  }, []);

  // The panes whose page was let go and is on its way back: under its last picture until it is at its place.
  const [returning, setReturning] = useState<ReadonlySet<string>>(
    () =>
      new Set(
        shown.panes.flatMap((pane, index) => {
          const key = visualizePageKey(sessionId, shown.id, index, pane);
          return visualizePageRecord(key) ? [key] : [];
        })
      )
  );
  const placed = (key: string) =>
    setReturning((current) => (current.has(key) ? new Set([...current].filter((one) => one !== key)) : current));

  const bufferedIndices: number[] = [];
  const items = shown.panes.map((pane, index) => {
    const key = visualizePageKey(sessionId, shown.id, index, pane);
    const paneKey = remoteDocumentPaneKey(sessionId, shown, index);
    const asPageImages = drawsDocumentAsPageImages(pane, remoteSource, pagesFailed, paneKey);
    const item = visualizePaneContent({
      sessionId,
      shown,
      pane,
      index,
      live,
      sourceOn,
      remoteSource,
      asPageImages,
      onPagesUnavailable: () => onPagesUnavailable(paneKey),
      onReady: remoteSource
        ? undefined
        : (revision) => {
            readyRevisions.current.set(index, revision);
            // A viewer is ready once it stands at its place.
            if (pane.kind !== 'html') placed(key);
            maybeReportReady();
          },
      onPlaced: () => {
        placed(key);
        pagePlaced(index);
      },
    });
    if (!remoteSource && item.buffered) bufferedIndices.push(index);
    // A document goes back to a place of its own; its card shows its first page.
    const covered =
      item.buffered &&
      returning.has(key) &&
      (pane.kind === 'html' ||
        visualizePagePicture(key) !== undefined ||
        visualizePageRecord(key)?.viewer !== undefined);
    return { pane, index, key, covered, ...item };
  });
  const covered = items.some((item) => item.covered);

  latest.current = {
    sessionId,
    tabId: shown.id,
    revision: shown.revision,
    live,
    remote: Boolean(remoteSource),
    bufferedIndices,
    covered,
  };
  const bufferedKey = bufferedIndices.join(',');
  // biome-ignore lint/correctness/useExhaustiveDependencies: bufferedKey stands for bufferedIndices
  useEffect(() => {
    maybeReportReady();
  }, [live, shown.id, shown.revision, bufferedKey, covered, maybeReportReady]);
  const inWindow = useWindowSeen();
  const inFront = (live || waking) && onScreen;
  const watched = useWatched(body);
  const seen = (inFront && inWindow) || watched;
  // A picture, a player or a document viewer runs none of the agent's code.
  const runs = shown.panes.some((pane) => pane.kind === 'html' || pane.inline);
  const release = () => {
    unload(shown.id);
    // A capture waits for the pages that come back, not for those that were here.
    if (!remoteSource)
      void window.mixdogDesktop
        ?.visualizeCommand?.({ sessionId, tabId: shown.id, action: 'ready', revision: null })
        ?.catch(() => {});
  };
  const held = () => holdsVisualizePages(body.current) || leaveViewers(sessionId, shown, body.current);
  useVisualizeFrameCap({ body, seen, runs, held, release });
  useUnseenRelease({ seen, after: runs ? UNSEEN_PAGE_MS : UNSEEN_VIEWER_MS, held, release });
  useRestOnLeave(body);
  // A choice still asked about goes with the page that made it: it holds that page's frame.
  useEffect(() => () => releaseVisualizeProposals(sessionId, shown.id), [sessionId, shown.id]);
  const attach = useCallback(
    (element: HTMLDivElement | null) => {
      body.current = element;
      if (live) setBody(element);
    },
    [body, live, setBody]
  );

  return (
    <div
      ref={attach}
      onLoadCapture={(event) => {
        onLoadCapture(event);
        // Main runs the page script in each loaded page, on screen or not: it tells what the user leaves in it. A paired
        // device's page carries it.
        if (!remoteSource && (event.target as Element).matches('iframe[data-visualize-page]'))
          void window.mixdogDesktop?.visualizeFeedbackAttach?.(sessionId, shown.id).catch(() => {});
      }}
      className={`visualize-body${stacked ? ' is-stacked' : ''}${shown.compare && shownCount > 2 && !stacked && solo === null ? ' is-compare-grid' : ''}${solo === null ? '' : ' is-solo'}`}
      data-kept={live ? undefined : ''}
      aria-hidden={live ? undefined : true}
      inert={live || watched ? undefined : true}
      data-visualize-body={live ? (onScreen ? '' : 'covered') : undefined}
      data-visualize-session={live ? sessionId : undefined}
      data-visualize-tab={live ? shown.id : undefined}
    >
      {items.map(({ pane, index, key, covered: returns, content, buffered, showSource, viewerFrame }) => (
        <VisualizePaneCell
          // The revision remounts a pane when its file changed on disk
          // (a buffered frame swaps in place instead).
          // Panes are positional (pane N is the Nth file), never reordered.
          key={buffered ? `${shown.id}:${index}` : `${shown.id}:${shown.revision}:${index}`}
          sessionId={sessionId}
          shown={shown}
          pane={pane}
          index={index}
          live={live}
          inFront={inFront}
          panelActive={panelActive}
          solo={solo}
          content={content}
          showSource={showSource}
          viewerFrame={viewerFrame}
          commenting={live && commenting}
          zoom={zoom}
          showSolo={showSolo}
          returning={returns}
          arriving={arriving}
          rested={rested && !soloShown.waking}
          onPlaced={() => placed(key)}
        />
      ))}
    </div>
  );
}

/** The recently viewed tabs stay mounted, hidden: switching back shows the
 *  page as it was instead of reloading it (an empty pane, then the page
 *  painting again). Only the shown body is the panel's body. */
function VisualizeBodies({
  sessionId,
  keptTabs,
  activeId,
  wakingId,
  restingTabs,
  unload,
  panelActive,
  bodyWidth,
  setBody,
  sourceOn,
  remoteSource,
  pagesFailed,
  onPagesUnavailable,
  commenting,
  zoom,
  showSolo,
  notice,
}: {
  sessionId: string;
  keptTabs: VisualizeTab[];
  /** '' while `notice` stands in for the active tab (its body then stays mounted, kept). */
  activeId: string;
  /** The tab about to be shown (useShownTab), or the shown one. */
  wakingId: string;
  restingTabs: Set<string>;
  unload(id: string): void;
  panelActive: boolean;
  bodyWidth: number;
  setBody(element: HTMLDivElement | null): void;
  sourceOn: boolean;
  remoteSource: DesktopApi['visualizePaneSource'];
  pagesFailed: ReadonlySet<string>;
  onPagesUnavailable(paneKey: string): void;
  commenting: boolean;
  zoom: VisualizeZoom;
  showSolo(index: number | null): void;
  notice: ReactNode;
}) {
  return (
    <div className="visualize-bodies">
      {notice}
      {keptTabs.map((shown) => (
        <VisualizeTabBody
          key={shown.id}
          sessionId={sessionId}
          shown={shown}
          live={shown.id === activeId}
          waking={shown.id === wakingId}
          restingTabs={restingTabs}
          unload={unload}
          panelActive={panelActive}
          bodyWidth={bodyWidth}
          setBody={setBody}
          sourceOn={sourceOn}
          remoteSource={remoteSource}
          pagesFailed={pagesFailed}
          onPagesUnavailable={onPagesUnavailable}
          commenting={commenting}
          zoom={zoom}
          showSolo={showSolo}
        />
      ))}
    </div>
  );
}

/** What to show of things named by a key: the `wanted` one, or, while it wakes, the one `shown` before. A page that rested draws
 *  its first frame one after it is back in the window; shown at once, it would be blank for it. */
function useWaking(wanted: string, rests: (before: string) => boolean): { shown: string; waking: boolean } {
  const [state, setState] = useState({ shown: wanted, next: wanted });
  let now = state;
  if (state.next !== wanted) {
    // A hidden window runs no animation frames to wake it in, and shows no blank one.
    const wakes = state.shown !== wanted && rests(state.shown) && windowSeen();
    now = { shown: wakes ? state.shown : wanted, next: wanted };
    setState(now);
  }
  const waking = now.shown !== now.next;
  const { next } = now;
  useEffect(() => {
    if (!waking) return undefined;
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => setState({ shown: next, next }));
    });
    return () => cancelAnimationFrame(frame);
  }, [waking, next]);
  return { shown: now.shown, waking };
}

/** The tab to show: `wanted`, or, while its resting body wakes, the one shown before it. */
function useShownTab(
  sessionId: string,
  tabs: VisualizeTab[],
  wanted: VisualizeTab | null,
  restingTabs: Set<string>
): VisualizeTab | null {
  const keyOf = (tab: VisualizeTab | null) => (tab ? `${sessionId}\0${tab.id}` : '');
  const tabOf = (key: string) => tabs.find((tab) => keyOf(tab) === key);
  const { shown, waking } = useWaking(
    keyOf(wanted),
    (before) => wanted !== null && restingTabs.has(wanted.id) && tabOf(before) !== undefined
  );
  return (waking && tabOf(shown)) || wanted;
}

/** A recently viewed tab: its pages are at `revision`, or were when they were `unloaded`. */
interface RecentTab {
  id: string;
  revision: number;
  unloaded: boolean;
}

/** The shown tab and those viewed before it, which stay mounted (hidden) until `unload`, or until their content changes
 *  while they are not among `seen`; being seen mounts them again. */
function useKeptTabs(
  tabs: VisualizeTab[],
  tabId: string,
  seen: readonly string[],
  body: HTMLElement | null
): { keptTabs: VisualizeTab[]; unload(id: string): void } {
  const [recentTabs, setRecentTabs] = useState<RecentTab[]>([]);
  const keptIds = [...(tabId ? [tabId] : []), ...recentTabs.map(({ id }) => id).filter((id) => id !== tabId)];
  const kept = keptIds.flatMap((id) =>
    tabs
      .filter((candidate) => candidate.id === id)
      .map(({ revision, panes }): RecentTab => {
        const before = recentTabs.find((recent) => recent.id === id);
        if (!before || seen.includes(id)) return { id, revision, unloaded: false };
        if (before.revision === revision) return before;
        // The host waits for a static pane's report of each new render, and a document viewer takes its place along.
        const reloads = panes.some(({ kind }) => kind === 'inline' || kind === 'pdf' || kind === 'document');
        return { id, revision, unloaded: before.unloaded || (!reloads && !(id === tabId && holdsCommentText(body))) };
      })
  );
  // Set while rendering: a page that goes never starts on its new revision.
  if (JSON.stringify(kept) !== JSON.stringify(recentTabs)) setRecentTabs(kept);
  const unload = useCallback(
    (id: string) =>
      setRecentTabs((current) => current.map((recent) => (recent.id === id ? { ...recent, unloaded: true } : recent))),
    []
  );
  const loadedIds = kept.filter(({ unloaded }) => !unloaded).map(({ id }) => id);
  // Mount order, never the viewing or the state's order (an agent's reopen
  // moves its tab last): a moved iframe would reload.
  const mounted = useRef<string[]>([]);
  const stay = mounted.current.filter((id) => loadedIds.includes(id));
  mounted.current = [
    ...stay,
    ...tabs.filter((candidate) => loadedIds.includes(candidate.id) && !stay.includes(candidate.id)).map(({ id }) => id),
  ];
  const keptTabs = mounted.current.flatMap((id) => tabs.filter((candidate) => candidate.id === id));
  return { keptTabs, unload };
}

/** Remembers whether the session's panel is on screen, and closes the panel
 *  when its last tab closes. */
function useVisualizePanelLifecycle(
  sessionId: string,
  active: boolean,
  /** Its conversation is not on screen: it was not closed, and has no panel to close. */
  parked: boolean,
  tabCount: number,
  onClose: () => void
) {
  // Remember whether this session's panel is on screen so a renderer reload
  // brings it back. Leaving the session is not hiding it; moving this pane's
  // dock to another view (or closing it) is.
  const shown = useRef({ sessionId: '', active: false });
  useEffect(() => {
    const previous = shown.current;
    if (active) markVisualizePanelShown(sessionId);
    else if (previous.active && previous.sessionId === sessionId) markVisualizePanelHidden(sessionId);
    shown.current = { sessionId, active };
    // On screen now: the open policy keeps the user's tab pick while it is.
    if (!active || parked) return undefined;
    setVisualizePanelOnScreen(sessionId, true);
    return () => setVisualizePanelOnScreen(sessionId, false);
  }, [sessionId, active, parked]);

  // Closing the last tab (the user's × or the agent's close) closes the
  // panel instead of leaving it empty. Unlike the header ×, the next agent
  // open may reveal it again.
  const seen = useRef({ sessionId, count: tabCount });
  // biome-ignore lint/correctness/useExhaustiveDependencies: the tab count reaching zero is the trigger; onClose is read at that moment
  useEffect(() => {
    const previous = seen.current;
    seen.current = { sessionId, count: tabCount };
    if (!active || previous.sessionId !== sessionId || previous.count === 0 || tabCount > 0) return;
    if (!parked) onClose();
    allowVisualizeReveal(sessionId);
  }, [sessionId, active, tabCount]);
}

/** The panel without a tab: whether its tabs are still on their way, could not be read, or there are none. */
function VisualizeEmptyPanel({ sessionId }: { sessionId: string }) {
  const reason = useVisualizeEmptyReason(sessionId);
  return (
    <div className="visualize-empty mx-empty-state" ref={emptyStateHost} role="status">
      {reason === 'loading' ? t('Loading…') : null}
      {reason === 'none' ? t('Results the agent shows will appear here.') : null}
      {reason === 'failed' ? (
        <>
          {t('Failed to load page')}
          <button type="button" className="mx-button" onClick={() => void awaitVisualizeStateReady(sessionId)}>
            {t('Retry')}
          </button>
        </>
      ) : null}
    </div>
  );
}

interface VisualizePaneProps {
  sessionId: string;
  active: boolean;
  onClose(): void;
}

/** Hands what the panel shows to the window it goes to (separate/visualize-surface.tsx). */
function useStandingPanel(
  sessionId: string,
  tab: VisualizeTab | null,
  body: HTMLElement | null,
  view: VisualizePanelView
) {
  const live = useRef({ tab, body, view });
  live.current = { tab, body, view };
  useLayoutEffect(() => {
    const shownPanes = () => {
      const { tab: shown, body: content } = live.current;
      return [
        ...(content?.querySelectorAll<HTMLElement>('[data-visualize-pane]:not([inert]) > .visualize-pane-content') ??
          []),
      ].flatMap((area) => {
        const index = Number(area.parentElement?.dataset.visualizePane);
        const pane = shown?.panes[index];
        return shown && pane ? [{ key: visualizePageKey(sessionId, shown.id, index, pane), pane, area }] : [];
      });
    };
    return standVisualizePanel(sessionId, {
      view: () => live.current.view,
      landings: () =>
        new Map(
          shownPanes().flatMap(({ key, area }) => {
            const landing = paneLanding(area);
            return landing ? [[key, landing] as const] : [];
          })
        ),
      rest() {
        if (live.current.body) restVisualizeSound(live.current.body);
      },
      async picture() {
        for (const { key, pane, area } of shownPanes()) {
          const frame = area.querySelector('iframe');
          if (!frame || pane.kind === 'inline') continue;
          // A picture is kept of a remembered page only.
          rememberVisualizePage(key, {});
          await keepVisualizePagePicture(key, frame, area, pane.kind === 'html');
        }
      },
    });
  }, [sessionId]);
}

/** Where a pane's player or drawn markup stands: read here, as nothing in it tells. */
function paneLanding(area: HTMLElement): VisualizePageLanding | null {
  const player = area.querySelector<HTMLMediaElement>('video, audio');
  if (player) return { media: { time: player.currentTime, playing: !player.paused && !player.ended } };
  const view = area.querySelector<HTMLIFrameElement>('iframe[data-visualize-inline]')?.contentWindow;
  return view ? { scroll: { x: view.scrollX, y: view.scrollY } } : null;
}

export function VisualizePane(props: VisualizePaneProps) {
  return <VisualizePanel key={useVisualizeArrivals(props.sessionId)} {...props} />;
}

function VisualizePanel({ sessionId, active, onClose }: VisualizePaneProps) {
  const [arrived] = useState(() => arrivingVisualizeView(sessionId));
  const state = useVisualizeTabsHere(useVisualizeState(sessionId, true), arrived?.tabId);
  const letGo = useContext(ParkedSurfaceContext);
  const parked = letGo !== null;
  const stripTabs = useTabsHere('visualize', sessionId, state.tabs);
  // Present only on a paired remote client.
  const remoteSource = window.mixdogDesktop?.visualizePaneSource;
  const wanted = state.tabs.find((candidate) => candidate.id === state.active) ?? state.tabs.at(-1) ?? null;
  const [restingTabs] = useState(() => new Set<string>());
  const tab = useShownTab(sessionId, state.tabs, wanted, restingTabs);
  const tabId = tab?.id ?? '';
  // A chat card's file that is gone: said in place of the active tab, named in full by the tooltip.
  const missing = useVisualizeMissingTarget(sessionId);
  const missingNotice = missing ? (
    <div className="visualize-empty mx-empty-state" ref={emptyStateHost} role="status" title={missing}>
      {t('File not found.')}
    </div>
  ) : null;
  // The tab whose actions and chrome the panel offers: none while the line hides it.
  const chromeTab = missing ? null : tab;
  // The tab whose page-problem list is expanded.
  const [problemsOpen, setProblemsOpen] = useState(arrived?.problems ? arrived.tabId : '');
  const toggleProblems = (id: string, selected: boolean) => {
    if (!selected) activateVisualizeTab(sessionId, id);
    setProblemsOpen(selected && problemsOpen === id ? '' : id);
  };

  useVisualizePanelLifecycle(sessionId, active, parked, state.tabs.length, onClose);
  // Tabs opened or updated behind the user's pick wear a dot until viewed.
  const updated = useVisualizeUpdatedTabs(sessionId);

  const strip = useVisualizeStripReveal(active, tabId, state.tabs.length);

  // Panes stack when the body is too narrow to give each a usable width.
  const [body, setBody] = useState<HTMLDivElement | null>(null);
  const bodyWidth = useElementWidth(body);
  useReportPanelSize(body, active && !parked);
  // One pane of a split tab shown alone (visualize-solo-pane): the others stay
  // mounted (no page reloads), only hidden.
  const paneCount = tab?.panes.length ?? 0;
  const solo = useVisualizeSoloPane(sessionId, tabId, paneCount);
  const showSolo = (index: number | null) => setVisualizeSoloPane(sessionId, tabId, index);

  const onScreen = useInFront(active);
  const seenTabs = useWindowSeen() && onScreen && !missing ? [tabId, wanted?.id ?? ''] : [];
  const { keptTabs, unload } = useKeptTabs(state.tabs, tabId, seenTabs, body);
  // Out of sight with its conversation, the panel goes once no tab of it is left loaded.
  const empty = keptTabs.length === 0;
  useEffect(() => {
    if (empty) letGo?.();
  }, [empty, letGo]);

  // Remote PDF / Office panes that fell back from rasterized page images to
  // Chromium's built-in viewer frame, keyed by session/tab/revision/pane.
  const [pagesFailed, setPagesFailed] = useState<ReadonlySet<string>>(() => new Set());
  const onPagesUnavailable = useCallback((paneKey: string) => {
    setPagesFailed((current) => {
      if (current.has(paneKey)) return current;
      const next = new Set(current);
      next.add(paneKey);
      return next;
    });
  }, []);

  // Content scale of the active tab; the zoom bar is a shared preference.
  const [panel, setPanel] = useState<HTMLElement | null>(null);
  const zoomBarVisible = useZoomBarVisible();
  // The shown panes the zoom draws: never a document viewer, which zooms itself.
  const scaledPanes = (chromeTab?.panes ?? []).filter((pane, index) => {
    if (solo !== null && solo !== index) return false;
    const asPages = chromeTab
      ? drawsDocumentAsPageImages(pane, remoteSource, pagesFailed, remoteDocumentPaneKey(sessionId, chromeTab, index))
      : false;
    return !visualizeViewerFrame(pane.kind, asPages);
  });
  const zoomable = scaledPanes.some((pane) => pane.kind !== 'audio' && pane.kind !== 'video');
  const zoomControl = useVisualizeZoom({
    panel,
    // Not the revision: a reload of the tab's files keeps the user's zoom.
    scopeKey: tab ? visualizeZoomKey(sessionId, tab.id) : '',
    enabled: onScreen && scaledPanes.length > 0,
    initial: arrived && { key: visualizeZoomKey(sessionId, arrived.tabId), scale: arrived.zoom },
  });

  const { commenting, setComment, commentAction } = useVisualizeCommentMode(sessionId, chromeTab, body, onScreen);

  useVisualizeSoloKeys({ active: onScreen && !commenting && !missing, solo, sessionId, tabId, paneCount });

  const {
    elementsOpen,
    setElementsOpen,
    inspection,
    hasHtml,
    elementsAction,
    tweaksOpen,
    setTweaksOpen,
    hasTweaks,
    tweaksAction,
  } = useVisualizeDrawers(sessionId, chromeTab, body);

  // "All visuals", the source toggle and the export menu.
  const extras = useVisualizePanelExtras(sessionId, chromeTab, Boolean(remoteSource), arrived?.source);

  useStandingPanel(sessionId, tab, body, {
    tabId,
    zoom: zoomControl.scale,
    comment: commenting,
    elements: elementsOpen,
    tweaks: tweaksOpen,
    problems: Boolean(tabId) && problemsOpen === tabId,
    source: extras.sourceTabs,
  });
  // After every effect above took its part of the view.
  useEffect(() => {
    if (tabId) visualizePanelArrived(sessionId);
  }, [sessionId, tabId]);

  useMobileBack(onScreen && Boolean(chromeTab?.problems?.length && problemsOpen === chromeTab.id), () =>
    setProblemsOpen('')
  );
  useMobileBack(onScreen && Boolean(chromeTab && hasTweaks && tweaksOpen), () => setTweaksOpen(false));
  useMobileBack(onScreen && Boolean(chromeTab && hasHtml && elementsOpen), () => setElementsOpen(false));
  useMobileBack(onScreen && commenting, () => setComment(false));

  const left = (
    <VisualizeTabStrip
      sessionId={sessionId}
      tabs={stripTabs}
      activeId={missing ? undefined : tab?.id}
      wantedId={wanted?.id}
      strip={strip}
      updated={updated}
      problemsOpen={problemsOpen}
      onToggleProblems={toggleProblems}
    />
  );
  return (
    <SurfaceActiveContext.Provider value={onScreen}>
      <section ref={setPanel} className="visualize-pane" aria-label={t('Visualize')} hidden={!active || undefined}>
        <DockHeaderRow
          className="session-diff-header"
          part={{ kind: 'visualize', sessionId }}
          ariaLabel={t('Visualize')}
          left={left}
          actions={visualizeHeaderActions([
            ...extras.actions,
            ...elementsAction,
            ...tweaksAction,
            ...commentAction,
            zoomBarAction(),
          ])}
          external={extras.external}
          onClose={onClose}
        />
        {chromeTab?.problems?.length && problemsOpen === chromeTab.id ? <VisualizeProblemList tab={chromeTab} /> : null}
        {chromeTab && hasTweaks && tweaksOpen ? (
          <VisualizeTweaksDrawer sessionId={sessionId} tab={chromeTab} onHide={() => setTweaksOpen(false)} />
        ) : null}
        {chromeTab && hasHtml && elementsOpen ? (
          <VisualizeElements
            tab={chromeTab}
            readings={inspection.readings}
            refresh={inspection.refresh}
            highlight={inspection.highlight}
            onClose={() => setElementsOpen(false)}
            onPin={(pane, selector) => startElementPin(chromeTab.id, pane, selector, setComment)}
          />
        ) : null}
        {tab ? (
          <VisualizeBodies
            sessionId={sessionId}
            keptTabs={keptTabs}
            activeId={missing ? '' : tab.id}
            wakingId={wanted?.id ?? ''}
            restingTabs={restingTabs}
            unload={unload}
            panelActive={onScreen}
            bodyWidth={bodyWidth}
            setBody={setBody}
            sourceOn={extras.sourceOn}
            remoteSource={remoteSource}
            pagesFailed={pagesFailed}
            onPagesUnavailable={onPagesUnavailable}
            commenting={commenting}
            zoom={zoomControl}
            showSolo={showSolo}
            notice={missingNotice}
          />
        ) : (
          (missingNotice ?? <VisualizeEmptyPanel sessionId={sessionId} />)
        )}
        {chromeTab && ((zoomable && zoomBarVisible) || paneCount > 1) && (
          <VisualizeZoomPill
            tab={chromeTab}
            solo={solo}
            panel={panel}
            zoom={zoomControl}
            zoomable={zoomable}
            showSolo={showSolo}
          />
        )}
      </section>
    </SurfaceActiveContext.Provider>
  );
}
