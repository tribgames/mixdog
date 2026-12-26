import {
  AlertTriangle,
  BarChart3,
  ChevronLeft,
  ChevronRight,
  CodeXml,
  Columns3,
  FileText,
  FileType,
  Image,
  LayoutGrid,
  type LucideIcon,
  Music,
  PenTool,
  Video,
  Workflow,
} from 'lucide-react';
import {
  createContext,
  type CSSProperties,
  type ReactNode,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';

import { agentPoolStore } from './agent-activity-model';
import { useListedSessions } from './app-session-catalog';
import type { TranscriptItem } from './desktop-types';
import { t } from './i18n';
import { usePersistedThumbnail, useThumbnailPicture } from './persisted-thumbnail';
import { reportVisualizeFailure } from './visualize-failure';
import {
  monogramHue,
  noteVisualizeCards,
  noteVisualizeTurnCards,
  previewFileLabel,
  subscribeVisualizeCards,
  type VisualizeCardCall,
  finishedTargets,
  type VisualizeCardKind,
  visualizeCardCalls,
  visualizeCardGone,
  visualizeCardKind,
  visualizeCardHeldPicture,
  visualizeCardLiveThumbnail,
  visualizeCardNewest,
  visualizeCardOwnVersion,
  visualizeCardSupersededInTurn,
  visualizeCardsShown,
  visualizeCardTab,
  visualizeCardThumbnailLine,
  visualizeCardVersion,
  visualizeCardVersionTarget,
  visualizeInlineKindLabel,
  visualizeOwnerSessionId,
  visualizeTabForTargets,
  visualizeTurnEndAt,
} from './visualize-card-model';
import {
  TurnCardsDrawnContext,
  TurnChangesCard,
  TurnChangesContext,
  TurnChangesUndo,
  TurnRowsContext,
} from './TurnChangesCard';
import { forkSourcesAt } from './session-fork-groups';
import type { TranscriptRowModel } from './transcript-rows';
import { HeightSeat } from './transcript-height-motion';
import {
  type TurnChangesFile,
  type TurnChangesRef,
  type TurnChangesReply,
  decodeTurnEndChanges,
  fileIdentity,
  recordedTurnChanges,
  turnCardHeld,
  useDrawnTurnChanges,
  useTurnChanges,
} from './turn-changes-model';
import { MarkdownProjectContext } from './MarkdownLink';
import {
  claimTurnPreviewEnd,
  noteTurnPreviewTargets,
  subscribeTurnPreviews,
  takeTurnPreviewOpen,
  turnPreviewBadgeFor,
  turnPreviewFiles,
  turnPreviewOpenOrder,
  turnPreviewOpenPending,
  turnPreviewPage,
  turnPreviewTargets,
} from './turn-preview-model';
import type { VisualizeSessionState, VisualizeTabView } from '../shared/visualize';
import {
  awaitVisualizeStateReady,
  isVisualizeStatePending,
  openTurnPreviews,
  readVisualizeVersionThumbnail,
  reopenVisualizeContent,
  reopenVisualizeTargets,
  requestVisualizeVersion,
  revealVisualizeTab,
  subscribe as subscribeVisualizeStates,
  useVisualizeState,
  useVisualizeStatePending,
  useVisualizeHeldCalls,
  useVisualizeHeldSince,
  useVisualizePanelOnScreen,
  visualizeStateFor,
} from './visualize-store';
import './transcript-visualize-card.css';

/** The placeholder icon of each kind (no picture, or none yet). */
const KIND_ICONS: Record<VisualizeCardKind, LucideIcon> = {
  html: CodeXml,
  image: Image,
  markdown: FileText,
  mermaid: Workflow,
  svg: PenTool,
  chart: BarChart3,
  pdf: FileType,
  document: FileType,
  audio: Music,
  video: Video,
  split: Columns3,
};

/** The version a card stands for: the newest card follows its tab, an earlier
 *  one keeps the version its own turn ended on (an open that named no version
 *  on a tab that keeps them made its first). */
function cardVersion(
  sessionId: string,
  call: VisualizeCardCall,
  tab: VisualizeTabView | null,
  newest: boolean
): number {
  if (newest && tab && tab.version == null && tab.liveUnkept) return 0;
  return (
    visualizeCardOwnVersion(sessionId, call, visualizeCardVersion(tab), newest, tab) || (tab?.versions?.length ? 1 : 0)
  );
}

function callTitle(call: VisualizeCardCall, tab: VisualizeTabView | null): string {
  return (
    tab?.label ||
    call.label ||
    call.content?.title ||
    (call.content ? visualizeInlineKindLabel(call.content.kind) : call.targets.join(', '))
  );
}

/** Show the call's tab on the card's version in the side panel, or open it
 *  again when it was closed (no agent turn). Rejects when the card's version
 *  cannot be shown (the panel then says why). */
async function openCall(sessionId: string, call: VisualizeCardCall): Promise<void> {
  const settled = isVisualizeStatePending(sessionId) ? await awaitVisualizeStateReady(sessionId) : true;
  const tab = visualizeCardTab(visualizeStateFor(sessionId), call);
  if (tab) {
    const newest = visualizeCardNewest(sessionId, call);
    const version = cardVersion(sessionId, call, tab, newest);
    revealVisualizeTab(sessionId, tab.id);
    const target = visualizeCardVersionTarget(call, tab, version, newest);
    if ((tab.version ?? null) !== target) await requestVisualizeVersion(sessionId, tab.id, target);
    return;
  }
  // Panel state reload failed and is still unknown: never send `reopen` for a tab that may still be open.
  if (!settled) throw new Error('visualize state unavailable');
  // A preview never opened has no tab id yet; main's reopen does not use it.
  const tabId = call.tabId || 'preview';
  await (call.content
    ? reopenVisualizeContent(sessionId, tabId, call.content, call.label)
    : reopenVisualizeTargets(sessionId, tabId, call.targets, call.label, { exact: call.exactTargets }));
}

/** Whether the tile has been on screen since it had `question` to ask ('' for none): a picture is asked for only then. */
function useTileSeen(tile: RefObject<HTMLElement | null>, question: string): boolean {
  const [seen, setSeen] = useState('');
  const waits = question !== '' && seen !== question;
  useEffect(() => {
    if (!waits || !tile.current || typeof IntersectionObserver === 'undefined') return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) setSeen(question);
    });
    observer.observe(tile.current);
    return () => observer.disconnect();
  }, [waits, question, tile]);
  // IntersectionObserver is missing only in test DOMs.
  return !waits || typeof IntersectionObserver === 'undefined';
}

/** The tab of the conversation a fork inherited `call` from: the fork's own panel holds none until the card is opened there. */
function inheritedTab(sourceId: string, call: VisualizeCardCall): VisualizeTabView | null {
  const state = visualizeStateFor(sourceId);
  if (call.preview) return visualizeTabForTargets(state, call.targets, call.exactTargets);
  const tab = visualizeCardTab(state, call);
  return tab?.id === call.tabId ? tab : null;
}

/** Whose panel an inherited card's picture is in, and its tab there; `wanted` while the card has no tab of its own. */
function useInheritedTab(
  sessionId: string,
  call: VisualizeCardCall,
  wanted: boolean
): { sourceId: string; tab: VisualizeTabView | null } {
  const sources = useListedSessions((rows) => (wanted ? forkSourcesAt(rows, sessionId, call.at).join('\n') : ''));
  // The nearest one that has it; one whose state is still to be read may be that, and is read for being followed.
  const nearest = () =>
    sources.split('\n').find((id) => id && (isVisualizeStatePending(id) || inheritedTab(id, call))) ?? '';
  const sourceId = useSyncExternalStore(subscribeVisualizeStates, nearest, () => '');
  useVisualizeState(sourceId);
  return { sourceId, tab: sourceId ? inheritedTab(sourceId, call) : null };
}

function tileState(closed: boolean, newest: boolean): string {
  if (closed) return 'closed';
  return newest ? 'open' : 'folded';
}

/** One tile of the turn's card: the picture of the tab's version, its title,
 *  version and where it is. Drawn only once the turn ended (ToolVisualizeCards). */
function VisualizeTile({
  call,
  sessionId,
  state,
  statePending,
  heldSince,
  heldCalls,
  onOpen,
}: {
  call: VisualizeCardCall;
  sessionId: string;
  state: VisualizeSessionState;
  statePending: boolean;
  heldSince: number | null;
  heldCalls: ReadonlySet<string> | null;
  onOpen: (call: VisualizeCardCall) => void;
}) {
  const newest = useSyncExternalStore(
    subscribeVisualizeCards,
    () => visualizeCardNewest(sessionId, call),
    () => true
  );
  const tab = visualizeCardTab(state, call);
  const inherited = useInheritedTab(sessionId, call, tab === null);
  const picturedTab = tab ?? inherited.tab;
  // A tile is drawn closed only when the host recorded it gone at turn end, or
  // when the panel state is settled and not holding this call and has no live
  // tab for it. Never draw it closed merely because panel state or a turn hold
  // has not delivered the tab yet.
  const callHeld = Boolean(call.callId && heldCalls?.has(call.callId)) || (heldSince !== null && call.at >= heldSince);
  const closed =
    !call.preview && (visualizeCardGone(state.goneOpens, call) || (tab === null && !statePending && !callHeld));
  const version = inherited.tab
    ? cardVersion(inherited.sourceId, call, inherited.tab, false)
    : cardVersion(sessionId, call, tab, newest);
  const unkeptLive = Boolean(newest && tab && tab.version == null && tab.liveUnkept);
  // The picture of this version, taken when its turn ended: from the tab while
  // it has it, else the copy saved under that version (a closed tile, an
  // earlier one, a restart), else asked of the host once. An unkept live reload
  // stays on placeholder until its own live picture (version 0) exists.
  const tabId = picturedTab?.id ?? '';
  const liveUrl = visualizeCardLiveThumbnail(picturedTab, version);
  const { held, id: heldId } = visualizeCardHeldPicture(picturedTab, version);
  const namedTab = call.tabId || tabId;
  const line =
    namedTab && (!unkeptLive || held) ? visualizeCardThumbnailLine({ ...call, tabId: namedTab }, version) : '';
  const asks = Boolean(tabId && (version || held)) && (!liveUrl || picturedTab?.thumbnailOffline === true);
  const tile = useRef<HTMLButtonElement>(null);
  const seen = useTileSeen(tile, asks ? `${line}|${heldId}` : '');
  const picture = useThumbnailPicture(
    sessionId,
    line,
    liveUrl ? { url: liveUrl, temporary: picturedTab?.thumbnailOffline } : undefined,
    asks && seen
      ? () => readVisualizeVersionThumbnail(tab ? sessionId : inherited.sourceId, tabId, version)
      : undefined,
    heldId
  );
  // Once the tab is gone (a restart too) nothing says which version, or for a preview which tab, the card stood for:
  // such a card's last picture is also kept under the card itself.
  const namesVersion = !call.preview && version === (call.version ?? 0);
  const ownLine = picturedTab ? Boolean(picture && !picture.temporary) && !namesVersion : !picture;
  const last = usePersistedThumbnail(
    sessionId,
    ownLine ? `visualize|card|${call.callId ?? call.id}` : '',
    picturedTab ? picture?.url : undefined
  );
  const thumbnail = picture?.url ?? (picturedTab ? undefined : last);
  const kind = visualizeCardKind(call, picturedTab);
  const Icon = KIND_ICONS[kind.kind];
  const problems = tab?.problems?.length ?? 0;
  const title = callTitle(call, picturedTab);
  const panelOnScreen = useVisualizePanelOnScreen(sessionId);
  const shown = Boolean(tab && newest && panelOnScreen && state.active === tab.id);
  // The picture carries only "New", "Undone" (when reverted), and "Version N":
  // a newer version already says it was updated, so no status words (showing, updated, closed).
  const reverted = call.changeState === 'reverted';
  const badgeLabel = reverted ? t('Undone') : t('Preview badge: New');
  const markClass = reverted ? 'is-reverted' : call.badge ? `is-${call.badge}` : '';
  const versionLabel = version ? `${t('Version')} ${version}` : '';
  const tileAriaLabel = [title, reverted ? t('Undone') : '', versionLabel].filter(Boolean).join(', ');
  return (
    <button
      ref={tile}
      type="button"
      aria-label={tileAriaLabel}
      aria-current={shown ? 'true' : undefined}
      className={`transcript-visualize-tile${closed ? ' is-closed' : ''}${shown ? ' is-shown' : ''}`}
      title={closed ? t('Open again in the utility panel') : t('Show in the utility panel')}
      data-visualize-card={tileState(closed, newest)}
      data-badge={reverted ? undefined : call.badge}
      data-reverted={reverted ? 'true' : call.changeState === 'unknown' ? 'unknown' : undefined}
      data-visualize-tab={call.tabId}
      data-version={version || undefined}
      data-kind={kind.kind}
      onPointerDown={(event) => event.stopPropagation()}
      onClick={() => onOpen(call)}
    >
      <span className="transcript-visualize-thumb" aria-hidden="true">
        {thumbnail ? (
          <img src={thumbnail} alt="" draggable={false} />
        ) : (
          // Never a blank box: the kind's icon on a tint of the title's own.
          <span
            className="transcript-visualize-monogram"
            style={{ '--monogram-hue': monogramHue(title) } as CSSProperties}
          >
            <Icon size={24} strokeWidth={1.8} />
          </span>
        )}
        {markClass ? <span className={`transcript-visualize-badge is-mark ${markClass}`}>{badgeLabel}</span> : null}
        {version ? (
          <span className="transcript-visualize-badge is-version">
            <span className="transcript-visualize-version-word">{t('Version')} </span>
            {version}
          </span>
        ) : null}
        {problems ? (
          <span className="transcript-visualize-badge is-problem" title={t('Page problems')}>
            <AlertTriangle size={12} aria-hidden="true" />
            {problems}
          </span>
        ) : null}
      </span>
      <b className="transcript-visualize-name" title={title}>
        {title}
      </b>
    </button>
  );
}

/** The turn's one card, in the changed-files card's frame: a header (icon,
 *  "Previews N", the turn's Undo when it stands in for the changes, and
 *  "Show all") over a grid of tiles, one per panel tab on its final version. */
function VisualizeTurnCard({
  calls,
  sessionId,
  state,
  statePending,
  heldSince,
  heldCalls,
  compact = false,
  undo,
}: {
  calls: readonly VisualizeCardCall[];
  sessionId: string;
  state: VisualizeSessionState;
  statePending: boolean;
  heldSince: number | null;
  heldCalls: ReadonlySet<string> | null;
  /** Agent mode: the same card in the bubble column, at its width. */
  compact?: boolean;
  /** The turn's Undo, when this card stands in for every file the turn changed. */
  undo?: ReactNode;
}) {
  // A failure is the side panel's to report: a line here would move the transcript.
  const run = (list: readonly VisualizeCardCall[]) => {
    void (async () => {
      for (const call of list) {
        try {
          await openCall(sessionId, call);
        } catch (reason) {
          const name = callTitle(call, visualizeCardTab(visualizeStateFor(sessionId), call));
          reportVisualizeFailure(sessionId, reason, t("Couldn't open {{name}}.", { name }));
          return;
        }
      }
    })();
  };
  // Every tab of the turn comes up, the first one shown last.
  const showAll = () => run([...calls].reverse());
  const count = t('Previews {{n}}', { n: calls.length });
  const [page, setPage] = useState(0);
  const view = turnPreviewPage(calls, page);
  return (
    <section
      className={`transcript-visualize-turn${compact ? ' is-compact' : ''}`}
      aria-label={count}
      data-artifact="visualize"
      data-visualize-count={calls.length}
    >
      <div className="transcript-visualize-head">
        <span className="transcript-visualize-icon" aria-hidden="true">
          <LayoutGrid size={14} />
        </span>
        <strong className="transcript-visualize-title">{count}</strong>
        <span className="transcript-visualize-trail">
          {undo}
          <button
            type="button"
            className="transcript-visualize-all"
            onPointerDown={(event) => event.stopPropagation()}
            onClick={showAll}
          >
            {t('Show all')}
          </button>
        </span>
      </div>
      {/* A page of fewer tiles, or a tile more, eases the card to its height. */}
      <HeightSeat motionKey={`${view.page}|${view.items.length}`}>
        <div className="transcript-visualize-tiles">
          {view.items.map((call) => (
            <VisualizeTile
              key={call.id}
              call={call}
              sessionId={sessionId}
              state={state}
              statePending={statePending}
              heldSince={heldSince}
              heldCalls={heldCalls}
              onOpen={(one) => run([one])}
            />
          ))}
        </div>
      </HeightSeat>
      {/* The pager coming with a seventh tile, or going, eases the card; it stays out of the tiles' seat, so a pager
          button pressed stays in view as a page eases to its height. */}
      <HeightSeat motionKey={view.pages > 1}>
        {view.pages > 1 ? (
          <div className="transcript-visualize-pager">
            <button
              type="button"
              className="transcript-visualize-page"
              aria-label={t('Previous page')}
              disabled={view.page === 0}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={() => setPage(view.page - 1)}
            >
              <ChevronLeft size={14} aria-hidden="true" />
            </button>
            <span className="transcript-visualize-page-label">
              {view.page + 1} / {view.pages}
            </span>
            <button
              type="button"
              className="transcript-visualize-page"
              aria-label={t('Next page')}
              disabled={view.page === view.pages - 1}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={() => setPage(view.page + 1)}
            >
              <ChevronRight size={14} aria-hidden="true" />
            </button>
          </div>
        ) : null}
      </HeightSeat>
    </section>
  );
}
/** The conversation whose panel holds `sessionId`'s visualize tabs (see
 *  `visualizeOwnerSessionId`): the owner the host stamped on `calls`, else
 *  the agent pool, followed as it changes. */
function useVisualizeOwnerSession(sessionId: string, calls: readonly VisualizeCardCall[]): string {
  const pool = agentPoolStore(globalThis.window?.mixdogDesktop);
  const rows = useSyncExternalStore(pool.subscribe, pool.getSnapshot, pool.getSnapshot);
  return useMemo(() => visualizeOwnerSessionId(sessionId, rows ?? [], calls), [sessionId, rows, calls]);
}

function isCompletedTurnBoundary(row: TranscriptRowModel): boolean {
  if (row._tag === 'Error') return true;
  if (row._tag === 'AssistantPart') {
    return Boolean(row.completion) || row.item.kind === 'turndone' || Boolean(row.turnChanges);
  }
  return false;
}

export function trailingOpenTurnKey(rows: readonly TranscriptRowModel[]): string {
  let openTurnKey = '';
  let lastOpenIndex = -1;
  for (let index = rows.length - 1; index >= 0; index -= 1) {
    const row = rows[index];
    if (row._tag === 'Thinking' || row._tag === 'BandRest' || row._tag === 'TurnGap') continue;
    if (row._tag === 'UserMessage' && (row.item.steered || row.item.steer)) continue;
    if (isCompletedTurnBoundary(row)) break;
    if (!openTurnKey) openTurnKey = row.turnKey;
    lastOpenIndex = index;
    if (row._tag === 'UserMessage') break;
  }
  return openTurnKey ? `${openTurnKey}#${lastOpenIndex}` : '';
}

export const TrailingTurnKeyContext = createContext<string | null>(null);

export function isTrailingTurnTools(rows: readonly TranscriptRowModel[], items: readonly TranscriptItem[]): boolean {
  const probe = items[items.length - 1];
  if (!probe) return false;
  for (let index = rows.length - 1; index >= 0; index -= 1) {
    const row = rows[index];
    if (row._tag === 'UserMessage' && !row.item.steered && !row.item.steer) return false;
    if (isCompletedTurnBoundary(row)) return false;
    if (row._tag === 'ToolActivity' && row.items.includes(probe)) return true;
    if ('item' in row && row.item === probe) return true;
  }
  return false;
}

/** Under a tool group: one card per panel tab its `visualize` opens showed. */
export function ToolVisualizeCards({
  items,
  sessionId: transcriptSessionId,
  compact = false,
  frame,
  turnKey = '',
  rowTurnKey = '',
  turnChanges,
  replyText = '',
  endTurnKey = '',
  endedAt = 0,
}: {
  /** The turn's changed-files card: when every file it changed is shown by
   *  these cards, that card is not drawn and the last card carries its Undo. */
  turnChanges?: TurnChangesRef;
  items: readonly TranscriptItem[];
  sessionId: string;
  /** Agent mode's cards in the bubble column (VisualizeCard `compact`). */
  compact?: boolean;
  /** Seats the cards (agent mode: a chat row); nothing renders without cards. */
  frame?: (cards: ReactNode) => ReactNode;
  /** The turn of these items (coding mode's tool groups): a tab opened again
   *  in a later group of the same turn has its one card there. */
  turnKey?: string;
  /** Row turn key used to match reactive trailing-turn state without colliding with in-turn card superseding. */
  rowTurnKey?: string;
  /** The turn's final reply: a changed file it names is opened at the end. */
  replyText?: string;
  /** The turn this card ends (its rows' turn key): its end, when seen
   *  running here, opens its previews. */
  endTurnKey?: string;
  /** When the turn's last row was recorded (ms): its previews' time when it
   *  ran no tool round. */
  endedAt?: number;
}) {
  const { scope, state, live, opened } = useLiveVisualizeTargets(transcriptSessionId, items);
  const surface = useContext(TurnChangesContext);
  const rowsOf = useContext(TurnRowsContext);
  const trailingTurnToken = useContext(TrailingTurnKeyContext);
  const cardTurnKey = rowTurnKey || turnKey;
  const inTrailingTurn = useMemo(() => {
    if (trailingTurnToken === '') return false;
    if (rowsOf) return isTrailingTurnTools(rowsOf(), items);
    if (trailingTurnToken !== null && cardTurnKey) {
      const sep = trailingTurnToken.lastIndexOf('#');
      return (sep >= 0 ? trailingTurnToken.slice(0, sep) : trailingTurnToken) === cardTurnKey;
    }
    return true;
  }, [trailingTurnToken, rowsOf, items, cardTurnKey]);
  const turnHeld = turnChanges
    ? turnCardHeld(turnChanges, surface?.turnRunning, surface?.trailingCheckpointShown)
    : Boolean(surface?.turnRunning) && inTrailingTurn;
  // The card is drawn from the turn's own opens, in its row's first frame once
  // the transcript shows the turn ended: none is drawn (or redrawn per edit)
  // while the turn runs, and an open still running is not a card yet. What the
  // panel says later (the tab, its version and picture, an open with nothing
  // left) only fills tiles in place. While a wake runs on a card that stood
  // before, the opens the panel keeps back for it wait for its end.
  const heldSince = useVisualizeHeldSince(scope);
  const heldCalls = useVisualizeHeldCalls(scope);
  const statePending = useVisualizeStatePending(scope);
  const stillRuns = Boolean(surface?.turnRunning) && inTrailingTurn;
  const agentCalls = useMemo(
    () =>
      turnHeld
        ? NO_PREVIEW_CALLS
        : visualizeCardsShown(live, stillRuns ? heldSince : null, stillRuns ? heldCalls : null),
    [turnHeld, live, stillRuns, heldSince, heldCalls]
  );
  const previews = useTurnPreviews({
    sessionId: scope,
    state,
    items,
    opened,
    agentOpens: agentCalls.length > 0,
    turnChanges,
    replyText,
    heldSince,
    endTurnKey,
    endedAt,
  });
  const sessionId = scope;
  const calls = useMemo(
    () => (previews.calls.length ? [...agentCalls, ...previews.calls] : agentCalls),
    [agentCalls, previews.calls]
  );
  const superseded = useSyncExternalStore(
    subscribeVisualizeCards,
    () =>
      calls
        .filter((call) => visualizeCardSupersededInTurn(sessionId, turnKey, call))
        .map((call) => call.id)
        .join('\n'),
    () => ''
  );
  // After render: noting a newer card re-renders the earlier ones (on their
  // own versions, or gone when the same turn opened the tab again).
  useEffect(() => {
    noteVisualizeTurnCards(sessionId, turnKey, calls);
    noteVisualizeCards(sessionId, calls);
  }, [sessionId, turnKey, calls]);
  const kept = superseded ? calls.filter((call) => !superseded.split('\n').includes(call.id)) : calls;
  const shown = useMemo(() => kept.map(previews.marked), [kept, previews.marked]);
  const drawn = Boolean(sessionId) && shown.length > 0;
  const cards = drawn ? (
    <VisualizeTurnCard
      calls={shown}
      sessionId={sessionId}
      state={state}
      statePending={statePending}
      heldSince={heldSince}
      heldCalls={heldCalls}
      compact={compact}
      undo={turnChanges ? <TurnChangesUndo turnChanges={turnChanges} visualized={previews.visualized} /> : undefined}
    />
  ) : null;
  // The coding transcript's card comes and goes in place (a later open of the same tab takes it): the row eases.
  if (!frame)
    return (
      <HeightSeat motionKey={drawn} turnEnd>
        {cards}
      </HeightSeat>
    );
  // A chat's card comes in its own row under the turn's reply: added to a row already shown, it eases in.
  return cards ? (
    <HeightSeat motionKey={drawn} arrives turnEnd>
      {frame(cards)}
    </HeightSeat>
  ) : null;
}

const NO_CHANGED_FILES: readonly TurnChangesFile[] = [];
const NO_PREVIEW_CALLS: readonly VisualizeCardCall[] = [];

function useLiveVisualizeTargets(transcriptSessionId: string, items: readonly TranscriptItem[]) {
  const all = useMemo(() => visualizeCardCalls(items), [items]);
  // A sub-agent's or room member's opens and previews live in the panel of
  // the conversation it works for: its cards read their tabs (and its turn)
  // there, and open its previews there.
  const scope = useVisualizeOwnerSession(transcriptSessionId, all);
  const state = useVisualizeState(scope);
  // Every open is a tile from its turn's end on; one whose tab had nothing
  // left to show then (VisualizeTile) stays, drawn closed.
  const opened = useMemo(() => finishedTargets(all), [all]);
  return { scope, state, live: all, opened };
}

function useTurnPreviews({
  sessionId,
  state,
  items,
  opened,
  agentOpens,
  turnChanges,
  replyText,
  heldSince,
  endTurnKey,
  endedAt,
}: {
  sessionId: string;
  state: VisualizeSessionState;
  items: readonly TranscriptItem[];
  opened: readonly string[];
  /** The agent opened tabs this turn: its previews open without being
   *  shown, so the panel ends on the agent's own last open. */
  agentOpens: boolean;
  turnChanges?: TurnChangesRef;
  replyText: string;
  heldSince: number | null;
  endTurnKey: string;
  endedAt: number;
}) {
  const surface = useContext(TurnChangesContext);
  const changesSession = turnChanges ? (surface?.sessionId ?? '') : '';
  const checkpointId = turnChanges?.checkpointId ?? '';
  const running = turnCardHeld(turnChanges, surface?.turnRunning, surface?.trailingCheckpointShown);
  const { reply, fresh } = useTurnChanges({
    sessionId: changesSession,
    checkpointId,
    boundary: turnChanges?.boundary ?? '',
    enabled: Boolean(changesSession && checkpointId) && !running,
  });
  // The tiles come from the reply this view's changes card draws (TurnChangesCard.tsx): its turn-end / records' at the
  // turn's end, the read once that card takes it. Before that card's first commit, from what it will draw.
  const drawnReply = useDrawnTurnChanges(useContext(TurnCardsDrawnContext), changesSession, checkpointId);
  const rowsOf = useContext(TurnRowsContext);
  const project = useContext(MarkdownProjectContext) || '';
  const endChanges = useMemo(
    () =>
      turnChanges?.changes !== undefined ? decodeTurnEndChanges(checkpointId, turnChanges.changes, project) : null,
    [checkpointId, turnChanges?.changes, project]
  );
  // The rows are scanned only while neither the card's drawn reply, the read nor the turn's end has the changes.
  const needsRecorded =
    drawnReply === undefined && !reply && !endChanges && Boolean(rowsOf) && !running && Boolean(checkpointId);
  const recorded = useMemo(
    () => (needsRecorded && rowsOf ? recordedTurnChanges(rowsOf(), checkpointId, project) : null),
    [needsRecorded, rowsOf, checkpointId, project]
  );
  const drawn = drawnReply !== undefined ? drawnReply : (reply ?? endChanges ?? recorded);
  // Nothing new appears while the turn runs.
  const ready = Boolean(changesSession) && !running && drawn?.status === 'ready';
  const files = ready && drawn ? drawn.files : NO_CHANGED_FILES;
  const root = ready && drawn ? drawn.root : '';
  // Classification is fixed strictly from this turn's own records (`opened`, `replyText`, `files`)
  // and never depends on earlier loaded turns or live panel targets.
  const found = useMemo(() => turnPreviewFiles(files, root, opened, replyText), [files, root, opened, replyText]);
  const at = useMemo(() => Math.max(visualizeTurnEndAt(items), endedAt), [items, endedAt]);
  const calls = useMemo(() => {
    if (!found.length) return NO_PREVIEW_CALLS;
    return found.map(
      (file): VisualizeCardCall => ({
        id: `preview:${checkpointId}:${file.path}`,
        pending: false,
        targets: [file.target],
        ...(file.outside ? { exactTargets: true as const } : {}),
        label: previewFileLabel(file.path),
        tabId: visualizeTabForTargets(state, [file.target], Boolean(file.outside))?.id ?? '',
        at,
        preview: true,
        changeState: file.state,
        ...(file.badge ? { badge: file.badge } : {}),
      })
    );
  }, [found, state, at, checkpointId]);
  const marked = useCallback(
    (call: VisualizeCardCall): VisualizeCardCall => {
      if (call.preview || !files.length) return call;
      const badge = turnPreviewBadgeFor(call.targets, files, root);
      const matched =
        call.targets.length === 1
          ? files.find((candidate) => fileIdentity(root, candidate.path) === fileIdentity(root, call.targets[0]))
          : undefined;
      if (!badge && !matched) return call;
      return {
        ...call,
        ...(badge ? { badge } : {}),
        ...(matched ? { changeState: matched.state } : {}),
      };
    },
    [files, root]
  );
  const targets = useMemo(() => found.map((file) => file.target), [found]);
  const visualized = useMemo(() => (targets.length ? [...opened, ...targets] : opened), [opened, targets]);
  useLayoutEffect(() => {
    noteTurnPreviewTargets(changesSession, checkpointId, targets);
  }, [changesSession, checkpointId, targets]);
  const trailingEnd = Boolean(turnChanges?.trailing && changesSession) && !running;
  useEffect(() => {
    if (trailingEnd) claimTurnPreviewEnd(changesSession, endTurnKey, checkpointId);
  }, [trailingEnd, changesSession, endTurnKey, checkpointId]);
  // The opens are due once this end's own record has answered, not the one kept of an earlier end while it is read,
  // and once the host shows this turn's result: no turn is held, or only turns that started after this one ended.
  const shown = heldSince === null || (at > 0 && at < heldSince);
  const settled = fresh && Boolean(reply) && !running && shown;
  useEffect(() => {
    if (!settled || !reply || !turnPreviewOpenPending(changesSession, checkpointId)) return;
    takeTurnPreviewOpen(changesSession, checkpointId);
    // What opens is what the core read, whichever reply the tiles stand on.
    const read = reply.status === 'ready' ? turnPreviewFiles(reply.files, reply.root, opened, replyText) : [];
    const order = turnPreviewOpenOrder(read);
    const exactTargets = new Set(read.filter((preview) => preview.outside).map((preview) => preview.target));
    if (order.length) {
      void openTurnPreviews(sessionId, order, {
        reveal: !agentOpens,
        ...(exactTargets.size ? { exactTargets } : {}),
      });
    }
  }, [settled, reply, changesSession, checkpointId, opened, replyText, sessionId, agentOpens]);
  return { calls, marked, visualized };
}

/** Turn context needed to exclude automatic visualize previews from `TurnChangesCard` synchronously on render. */
export type TurnPreviewContext = {
  readonly sessionId: string;
  readonly toolItems: readonly TranscriptItem[];
  readonly replyText: string;
};

function SynchronousPreviewedTurnChangesCard({
  turnChanges,
  frame,
  visualized,
  previewContext,
}: {
  turnChanges: TurnChangesRef;
  frame?: (card: ReactNode) => ReactNode;
  visualized?: readonly string[];
  previewContext: TurnPreviewContext;
}) {
  const { toolItems, replyText } = previewContext;
  const opened = useMemo(() => finishedTargets(visualizeCardCalls(toolItems)), [toolItems]);
  const visualizedFor = useCallback(
    (reply: TurnChangesReply): readonly string[] | undefined => {
      const found = turnPreviewFiles(reply.files, reply.root, opened, replyText);
      if (!found.length) return visualized;
      const targets = found.map((file) => file.target);
      return visualized?.length ? [...visualized, ...targets] : targets;
    },
    [opened, replyText, visualized]
  );
  return (
    <TurnChangesCard turnChanges={turnChanges} frame={frame} visualized={visualized} visualizedFor={visualizedFor} />
  );
}

function SubscribedPreviewedTurnChangesCard({
  turnChanges,
  frame,
  visualized,
}: {
  turnChanges: TurnChangesRef;
  frame?: (card: ReactNode) => ReactNode;
  visualized?: readonly string[];
}) {
  const surface = useContext(TurnChangesContext);
  const sessionId = surface?.sessionId ?? '';
  const previews = useSyncExternalStore(
    subscribeTurnPreviews,
    () => turnPreviewTargets(sessionId, turnChanges.checkpointId),
    () => turnPreviewTargets(sessionId, turnChanges.checkpointId)
  );
  const shown = useMemo(
    () => (previews.length ? [...(visualized ?? []), ...previews] : visualized),
    [visualized, previews]
  );
  return <TurnChangesCard turnChanges={turnChanges} frame={frame} visualized={shown} />;
}

/** The turn's changed-files card, listing none of the files its preview card
 *  shows (the agent's opens, `visualized`, and the turn's previews). */
export function PreviewedTurnChangesCard({
  turnChanges,
  frame,
  visualized,
  previewContext,
}: {
  turnChanges: TurnChangesRef;
  frame?: (card: ReactNode) => ReactNode;
  visualized?: readonly string[];
  previewContext?: TurnPreviewContext;
}) {
  if (previewContext) {
    return (
      <SynchronousPreviewedTurnChangesCard
        turnChanges={turnChanges}
        frame={frame}
        visualized={visualized}
        previewContext={previewContext}
      />
    );
  }
  return <SubscribedPreviewedTurnChangesCard turnChanges={turnChanges} frame={frame} visualized={visualized} />;
}
