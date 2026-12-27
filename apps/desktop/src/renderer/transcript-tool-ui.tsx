import {
  AppWindow,
  Bot,
  Brain,
  Brush,
  ChevronRight,
  Code2,
  FileSpreadsheet,
  GitBranch,
  Globe,
  Layers3,
  Monitor,
  PackageOpen,
  Plug,
  ScrollText,
  Settings2,
} from 'lucide-react';
import React, {
  Suspense,
  lazy,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useContext,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from 'react';
import { callShellOutputs, type LiveShellOutput } from './desktop-snapshot-store';
import type { TranscriptItem } from './desktop-types';
import { firstMatchIn } from './conversation-find-highlight';
import { ConversationFindQueryContext, FoldedFindHint, toolItemsFindText } from './conversation-find-hint';
import { BrowserPeekLine, SavedSignInLines, browserOpenedPage } from './browser-peek-line';
import {
  onTerminalCommandAvailabilityChanged,
  revealSessionTerminalTab,
  terminalCommandRequestsAvailable,
} from './terminal-command-request';
import { getTerminalActivityStates, subscribeTerminalActivity } from './terminal-activity-store';
import {
  isLatestTerminalRun,
  noteTerminalRun,
  subscribeTerminalRuns,
  terminalRunState,
  terminalRunStateLabel,
  terminalRunsVersion,
  type TerminalRunState,
} from './terminal-run-status';
import {
  desktopToolActivityTerminalRuns,
  toolActivitySummaryParts,
  type ToolActivityTerminalRun,
} from './transcript-tool-core';
import { t } from './i18n';
import { registerIdleReclaim } from './idle-reclaim';
import { localizeToolHeaderFailure } from './transcript-tool-result';
import { preloadMarkdownBody } from './markdown-body-loader';
import { LocalPathMention, openWebLinkInSystemBrowser, webLinkMenu } from './MarkdownLink';
import {
  ScmContextMenu,
  elementMenuPoint,
  isContextMenuKey,
  pointerMenuPoint,
  type ScmContextMenuState,
} from './ScmContextMenu';
import { ToolComputerReadinessCard } from './transcript-computer-card';
import { usePersistedThumbnail } from './persisted-thumbnail';
import { rememberVisualizeTabTitles, visualizeCallTabTitle } from './visualize-card-model';
import { useToolOutcomeUnknown } from './connection-link-store';
import { MxIcon } from './MxIcon';
import { formatElapsed } from './text-format';
import { useClock } from './use-clock';
import { CodeDiff } from './transcript-diff';
import { TurnChangesContext, useToolTurn } from './TurnChangesCard';
import { requestSessionDiffTurn } from './session-diff-focus';
import { CopyControl, TextShimmer } from './transcript-primitives';
import { StreamingMarkdownFallbackContext } from './StreamingMarkdownBody';
import {
  capPresentation,
  previewOutputLines,
  resolveToolActivityPreviewState,
  toolActivityLooksMarkdown,
  type ToolActivityPreviewMode,
  type ToolActivityPresentation,
} from './transcript-tool-preview';
import { FullToolOutputButton, fullOutputButtonLabel, useFullToolOutput } from './tool-full-output';
import { useToolOutputPrefetch } from './tool-output-prefetch';
import { TranscriptArtifacts } from './transcript-artifacts-ui';
import { announceDisclosureToggle } from './transcript-disclosure-toggle';
import { END_TOLERANCE_PX, scrollMetrics, standsAtEnd } from './transcript-follow-rules';
import { isThought } from './transcript-rows';
import { thoughtReader, type ThoughtPart } from './thought-text';
import {
  forgetChosenWork,
  lineStands,
  setOpenedWork,
  thoughtSummary,
  useLiveThought,
  useOpenedWork,
  type WorkingLine,
} from './working-line';
import { HeightSeat, type HeightSeatProps } from './transcript-height-motion';
import { browserPageRequestsAvailable, requestBrowserPage } from './browser-page-request';
import { useBrowserPageIdentity } from './browser-page-identity';
import { useLoadableFavicon } from './link-kind-icon';
import { useLinkOpenPress } from './link-open-question';
import { linkOpenTarget } from './link-open-target';
import { webLinkOpensEitherWay } from './web-link-open';
import { toolActivityCallExpands, useToolActivityView, type ToolActivityExpansion } from './tool-activity-expansion';
import {
  ToolCode,
  ToolCommand,
  ToolFileList,
  ToolCopyGateContext,
  ToolPanel,
  ToolSections,
  toolCodeRowsPlain,
} from './transcript-tool-panel';
import {
  desktopToolActivityBrowserPage,
  desktopToolActivityCategory,
  desktopToolActivityItemPresentation,
  announceStartedTasks,
  rememberStartedTasks,
  startedTask,
  subscribeStartedTasks,
  diffTargetPath,
  flattenedToolActivityItems,
  isHookApprovalDenialToolItem,
  shortMachineId,
  TOOL_DETAIL_LABELS,
  toolActivityIsCompleted,
  toolItemDone,
  toolItemHasDiff,
  type ToolActivityBrowserPage,
  type ToolCardModel,
} from './transcript-tool-model';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { deriveToolCardModel, deriveToolOutcomeTone, splitLineDeltaTokens } from '../../../../packages/protocol-client/src/rows/tool-card-model.mjs';

interface DetailLinePart {
  text: string;
  delta?: '+' | '-';
}

const TOOL_DISCLOSURE_LIMIT = 1_000;
const toolDisclosureStates = new Map<string, boolean>();

function toolDisclosureKey(item: TranscriptItem, scope: string): string {
  const id = String(item.id ?? '').trim();
  return id ? `${scope}:${id}` : '';
}

function rememberToolDisclosure(key: string, open: boolean): void {
  if (!key) return;
  toolDisclosureStates.delete(key);
  toolDisclosureStates.set(key, open);
  while (toolDisclosureStates.size > TOOL_DISCLOSURE_LIMIT) {
    const oldest = toolDisclosureStates.keys().next().value;
    if (typeof oldest !== 'string') break;
    toolDisclosureStates.delete(oldest);
  }
}

// Disclosure state is visit-scoped and survives virtualized row remounts.
export function resetToolDisclosureScope(scope: string): void {
  if (!scope) return;
  const prefix = `${scope}:`;
  for (const key of [...toolDisclosureStates.keys()]) {
    if (key.startsWith(prefix)) toolDisclosureStates.delete(key);
  }
}

/** The name what the reader opened and closed goes by between windows (conversation-handed-over.ts). */
export const TOOL_DISCLOSURES = 'disclosures';

export function toolDisclosuresOf(scope: string): [string, boolean][] {
  return [...toolDisclosureStates].filter(([key]) => key.startsWith(`${scope}:`));
}

export function adoptToolDisclosures(entries: readonly (readonly [string, boolean])[]): void {
  for (const [key, open] of entries) rememberToolDisclosure(key, open);
}

// The expansion view is part of the key: switching it starts from its own
// defaults, and switching back to a saved mode finds the rows as they were left.
function toolActivityDisclosureKey(
  items: readonly TranscriptItem[],
  scope: string,
  viewKey: string,
  groupKey?: string
): string {
  const id = groupKey || String(items[0]?.id ?? '').trim();
  return id ? `${scope}:${viewKey}:tool-activity:${id}` : '';
}

/** Conversations on screen or kept mounted, by how many views hold them, and those the last view has left since the last
 *  idle reclaim. A new visit starts from the defaults anyway, so what a left one opened is kept for nothing. */
const disclosureHolders = new Map<string, number>();
const leftDisclosureScopes = new Set<string>();

export function holdToolDisclosureScope(scope: string): () => void {
  disclosureHolders.set(scope, (disclosureHolders.get(scope) ?? 0) + 1);
  leftDisclosureScopes.delete(scope);
  return () => {
    const left = (disclosureHolders.get(scope) ?? 1) - 1;
    if (left > 0) disclosureHolders.set(scope, left);
    else {
      disclosureHolders.delete(scope);
      leftDisclosureScopes.add(scope);
    }
  };
}

registerIdleReclaim(() => {
  for (const scope of leftDisclosureScopes) {
    resetToolDisclosureScope(scope);
    setOpenedWork(scope, '');
    forgetChosenWork(scope);
  }
  leftDisclosureScopes.clear();
});

/** Open state remembered per disclosure key across virtualized remounts. The
 *  transcript row's ResizeObserver picks up the height a flip changes.
 *  `chosen` is false while the row only follows `defaultOpen`. */
function useRememberedDisclosure(
  disclosureKey: string,
  defaultOpen = false
): [open: boolean, toggle: () => void, chosen: boolean, keepOpen: () => void] {
  const read = () => (disclosureKey ? toolDisclosureStates.get(disclosureKey) : undefined);
  const [remembered, setRemembered] = useState(read);
  // biome-ignore lint/correctness/useExhaustiveDependencies: read is a fresh closure over disclosureKey.
  useLayoutEffect(() => {
    setRemembered(read());
  }, [disclosureKey]);
  const open = remembered ?? defaultOpen;
  const choose = (next: boolean) => {
    rememberToolDisclosure(disclosureKey, next);
    setRemembered(next);
  };
  return [open, () => choose(!open), remembered !== undefined, () => choose(true)];
}

/** A body opened or closed in place eases its height (transcript-height-motion.tsx): it is drawn at once and grows
 *  from nothing, and a closing body stays drawn, as it showed, until it has closed. A reader's toggle is announced as
 *  it is pressed, before any of it reaches the page, so a transcript keeps the toggled row where it is on screen from
 *  the first frame (reduced motion included) until the change lands. */
function useToolActivityDisclosure(
  panelOpen: boolean,
  /** The row the reader toggles: a transcript keeps it where it is on screen while its size lands. */
  rowRef: React.RefObject<HTMLElement | null>
): {
  rendered: boolean;
  /** A body mounted now opens in place (the call was drawn closed before): it grows from nothing. */
  appear: boolean;
  onLanded: () => void;
  /** Called by the reader's toggle before it flips the state. */
  announce: (opening?: boolean) => void;
} {
  const [rendered, setRendered] = useState(panelOpen);
  if (panelOpen && !rendered) setRendered(true);
  // The open state the body's height last came to rest at; null while a change of it is on its way.
  const [landedOpen, setLandedOpen] = useState<boolean | null>(panelOpen);
  const [shownOpen, setShownOpen] = useState(panelOpen);
  if (shownOpen !== panelOpen) {
    setShownOpen(panelOpen);
    setLandedOpen(null);
  }
  const [announced, setAnnounced] = useState(0);
  const drawnClosed = useRef(!panelOpen);
  if (!panelOpen) drawnClosed.current = true;
  const panelOpenRef = useRef(panelOpen);
  panelOpenRef.current = panelOpen;
  const toggleLanded = useRef<(() => void) | null>(null);
  const landToggle = useCallback(() => {
    const landed = toggleLanded.current;
    toggleLanded.current = null;
    landed?.();
  }, []);

  const announce = useCallback(
    (opening = !panelOpenRef.current) => {
      // Announced before a previous toggle lands, so the transcript holds the row throughout.
      const previous = toggleLanded.current;
      toggleLanded.current = announceDisclosureToggle(rowRef.current, opening);
      previous?.();
      // Lifting a preview grows an already open body; its open flag won't change.
      if (opening && panelOpenRef.current) setLandedOpen(null);
      setAnnounced((count) => count + 1);
    },
    [rowRef]
  );

  // A toggle lands in the commit that leaves its body as it stays: opened in full, or closed and gone (at once when
  // the toggle changed nothing drawn).
  // biome-ignore lint/correctness/useExhaustiveDependencies: a toggle announced again is judged again
  useLayoutEffect(() => {
    if (landedOpen === panelOpen && rendered === panelOpen) landToggle();
  }, [landedOpen, rendered, panelOpen, announced, landToggle]);

  useEffect(() => landToggle, [landToggle]);

  const onLanded = useCallback(() => {
    const open = panelOpenRef.current;
    setLandedOpen(open);
    if (!open) setRendered(false);
  }, []);

  return { rendered, appear: drawnClosed.current, onLanded, announce };
}

interface ToolActivityGroupProps {
  /** The group's calls, and the model's thoughts among them, in the order they happened. */
  items: readonly TranscriptItem[];
  /** What the group goes by whichever call it begins with: a call drawn before the others would shut what is open. */
  groupKey?: string;
  disclosureScope?: string;
  /** The turn the group belongs to; scopes what is asked once per task. */
  turnKey?: string;
  /** Live trailing output reported by the currently running shell call: its row alone hears it. */
  liveOutput?: LiveShellOutput;
  /** The turn is at work in this group, which opens over its header: its working line, in place of the summary, or null
   *  while that stands elsewhere. */
  line?: WorkingLine | null;
  /** The turn is at work in this group, wherever its line stands: a group with a card or an open call has it under it. */
  running?: boolean;
  /** Something came after the group: the turn is not at work, stopped or ended in it. */
  goesOn?: boolean;
  /** Its turn's work is folded: only what its calls made for the person shows. */
  made?: boolean;
  /** What it holds stands open with no header, under its turn's line. */
  bare?: boolean;
}

const NO_OUTPUT: LiveShellOutput = { get: () => '', subscribe: () => () => undefined };

function foldCarriageReturns(line: string): string {
  if (!line.includes('\r')) return line;
  const frames = line.split('\r');
  for (let i = frames.length - 1; i >= 0; i -= 1) {
    const frame = frames[i];
    if (frame) return frame;
  }
  return '';
}

/** Keeps at most the last `maxLines` non-trailing-empty lines of live shell output,
 *  rewriting the current line on lone carriage returns as a terminal does. */
export function liveTailLines(text: string | undefined, maxLines = 5): string {
  if (!text || maxLines <= 0) return '';
  const normalized = text.replace(/\r\n/g, '\n').replace(/\n+$/, '');
  if (!normalized) return '';
  const lines = normalized.split('\n');
  const tail = lines.length > maxLines ? lines.slice(-maxLines) : lines;
  return tail.map(foldCarriageReturns).join('\n');
}

/** The live projection rebuilds a group's items array on every tick from the
 *  same item objects; element identity is what decides a re-render. */
function sameToolActivityGroupProps(previous: ToolActivityGroupProps, next: ToolActivityGroupProps): boolean {
  if ((previous.disclosureScope ?? '') !== (next.disclosureScope ?? '')) return false;
  if ((previous.turnKey ?? '') !== (next.turnKey ?? '')) return false;
  if (previous.groupKey !== next.groupKey) return false;
  if (previous.liveOutput !== next.liveOutput || previous.line !== next.line) return false;
  if (previous.running !== next.running || previous.goesOn !== next.goesOn) return false;
  if (previous.made !== next.made || previous.bare !== next.bare) return false;
  if (previous.items === next.items) return true;
  return (
    previous.items.length === next.items.length && previous.items.every((item, index) => item === next.items[index])
  );
}

/** When a tool call started (epoch ms). Transcript items carry their start as
 *  `at`; `startedAt` wins where a projection provides one. */
function toolItemStartedAt(item: TranscriptItem): number {
  const ready = desktopToolActivityCategory(item.name, item.args) === 'Patch' && item.inputReadyAt;
  const value = Number(ready || item.startedAt || item.at || 0);
  return Number.isFinite(value) && value > 0 ? value : 0;
}

function ToolSummaryTitle({ summary }: { summary: ReturnType<typeof toolActivitySummaryParts> }) {
  const title = useRef<HTMLElement>(null);
  const previous = useRef<Set<string> | null>(null);
  useLayoutEffect(() => {
    if (previous.current) {
      for (const [index, { key }] of summary.phrases.entries()) {
        if (!previous.current.has(key)) title.current?.children[index]?.classList.add('tool-summary-arrival');
      }
    }
    previous.current = new Set(summary.phrases.map(({ key }) => key));
  }, [summary.phrases]);
  const label = summary.label || t('Tool use');
  return (
    <span className="tool-title tool-activity-title" title={label}>
      <b ref={title}>
        {summary.phrases.length ? summary.phrases.map(({ key, text }) => <span key={key}>{text}</span>) : label}
      </b>
    </span>
  );
}

/** Elapsed (from 5s) while the work is pending, so the one-second tick stops
 *  with it. */
function ToolWorkingStatus({ startedAt, counts }: { startedAt: number; counts?: LineCounts }) {
  const now = useClock(startedAt > 0);
  const elapsedMs = startedAt ? now - startedAt : 0;
  const elapsed = elapsedMs >= 5_000 ? formatElapsed(elapsedMs) : '';
  const timer = elapsed ? (
    <span className="tool-working">
      <span className="tool-working-elapsed">{elapsed}</span>
    </span>
  ) : null;
  if (!counts) return timer;
  return (
    <ToolSummaryTail hasDiff={Boolean(counts.additions || counts.deletions)} hasTime={Boolean(elapsed)}>
      <ToolDiffCounts counts={counts} />
      {timer}
    </ToolSummaryTail>
  );
}

type ToolSummaryTailProps = { hasDiff: boolean; hasTime: boolean; children: ReactNode };

/** The timer can leave in the same commit that the diff arrives. Ease their combined width once. */
class ToolSummaryTail extends React.Component<ToolSummaryTailProps> {
  private readonly box = React.createRef<HTMLSpanElement>();
  private motion?: Animation;

  override getSnapshotBeforeUpdate(before: ToolSummaryTailProps) {
    if (before.hasDiff === this.props.hasDiff && before.hasTime === this.props.hasTime) return null;
    return this.box.current?.getBoundingClientRect().width ?? null;
  }

  override componentDidUpdate(_before: ToolSummaryTailProps, _state: unknown, width: number | null) {
    const box = this.box.current;
    if (width === null || !box) return;
    this.motion?.cancel();
    const end = box.getBoundingClientRect().width;
    if (width === end || box.ownerDocument.defaultView?.matchMedia?.('(prefers-reduced-motion: reduce)').matches)
      return;
    this.motion = box.animate([{ width: `${width}px` }, { width: `${end}px` }], {
      duration: 180,
      easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)',
    });
  }

  override render() {
    return (
      <span ref={this.box} className="tool-summary-tail">
        {this.props.children}
      </span>
    );
  }
}

/** Live elapsed text since `startedAt` (from `minMs`), ticking on its own so
 *  only this leaf re-renders each second. */
const Elapsed = React.memo(function Elapsed({
  startedAt,
  prefix = '',
  minMs = 1_000,
}: {
  startedAt: number;
  prefix?: string;
  minMs?: number;
}) {
  const elapsedMs = Math.max(0, useClock(true) - startedAt);
  return elapsedMs >= minMs ? (
    <>
      {prefix}
      {formatElapsed(elapsedMs)}
    </>
  ) : null;
});

type LineCounts = { additions: number; deletions: number };

/** Lines a change adds and removes as one split pill ("+12 −3"). Both halves
 *  show once either is non-zero, so a row of pills lines up; nothing changed
 *  draws nothing. */
function ToolDiffCounts({ counts }: { counts: LineCounts | null }) {
  if (!counts || (counts.additions === 0 && counts.deletions === 0)) return null;
  return (
    <span
      className="tool-diff-counts"
      role="img"
      aria-label={t('Lines changed: +{{additions}} −{{deletions}}', counts)}
    >
      <i aria-hidden="true">+{counts.additions}</i>
      <em aria-hidden="true">−{counts.deletions}</em>
    </span>
  );
}

/** The lines every file change of a group adds and removes. */
function groupLineCounts(calls: readonly TranscriptItem[]): LineCounts {
  const total: LineCounts = { additions: 0, deletions: 0 };
  for (const item of calls) {
    if (desktopToolActivityCategory(item.name, item.args) !== 'Patch') continue;
    const counts = desktopToolActivityItemPresentation(item).diffCounts;
    if (!counts) continue;
    total.additions += counts.additions;
    total.deletions += counts.deletions;
  }
  return total;
}

/** Memoized: every TranscriptList render re-invokes renderRow for each row. */
export const ToolActivityGroup = React.memo(function ToolActivityGroup({
  items: steps,
  groupKey,
  disclosureScope = '',
  turnKey = '',
  liveOutput,
  line,
  running = false,
  goesOn = false,
  made = false,
  bare = false,
}: ToolActivityGroupProps) {
  const { mode, key: viewKey } = useToolActivityView();
  void warmToolMarkdownBody();
  const disclosureKey = toolActivityDisclosureKey(steps, disclosureScope, viewKey, groupKey);
  const items = useMemo(() => (steps.some(isThought) ? steps.filter((item) => !isThought(item)) : steps), [steps]);
  const calls = useMemo(() => flattenedToolActivityItems(items), [items]);
  const shown = useMemo(() => (items === steps ? calls : flattenedToolActivityItems(steps)), [items, steps, calls]);
  const lastShown = shown.at(-1);
  // Its provider keeps the words of a redacted thought to itself: a group of those alone has nothing to open.
  const plain = steps.length > 0 && steps.every((item) => isThought(item) && item.redacted === true);
  // Before the rows render: they name a visualize tab by the title it opened with.
  useMemo(() => rememberVisualizeTabTitles(disclosureScope, items), [disclosureScope, items]);
  // And a completion or a `task` call its command, as the call that started it gave it.
  useMemo(() => rememberStartedTasks(disclosureScope, items), [disclosureScope, items]);
  useLayoutEffect(announceStartedTasks);
  const readStartedKinds = () => calls.map((item) => startedTask(disclosureScope, item)?.kind ?? '').join();
  const startedKinds = useSyncExternalStore(subscribeStartedTasks, readStartedKinds, readStartedKinds);
  const [chosenOpen, toggleOpen] = useRememberedDisclosure(
    disclosureKey,
    calls.some((item) => toolActivityCallExpands(item, mode)) || (mode === 'all' && calls.length === 0)
  );
  const groupRef = useRef<HTMLElement | null>(null);
  const workRef = useRef<HTMLDivElement | null>(null);
  const [workOpen, toggleWork] = useWorkOverLine(disclosureScope, turnKey, disclosureKey, {
    hosts: line !== undefined && !plain,
    running: running && !plain,
    standsOpen: chosenOpen,
    stays: () => !goesOn || inUse(workRef.current),
  });
  const atWork = line !== undefined || workOpen;
  const open = (chosenOpen || bare) && !atWork && !plain;
  // What the line opens stands over it: the line, not the group's top, is what stays in view.
  const lineRef = useRef<HTMLButtonElement | null>(null);
  const work = useToolActivityDisclosure(workOpen, lineRef);
  const { rendered, appear, onLanded, announce } = useToolActivityDisclosure(open, groupRef);
  const handleToggleOpen = () => {
    announce();
    toggleOpen();
  };
  const handleToggleWork = () => {
    work.announce();
    // Safari leaves the focus where it was as a button is pressed.
    if (workRef.current?.contains(document.activeElement)) lineRef.current?.focus({ preventScroll: true });
    toggleWork();
    // Folded, it does not open again under its header.
    if (workOpen && chosenOpen) toggleOpen();
  };
  const contentId = useId();
  const workId = useId();
  const outcomeUnknown = useToolOutcomeUnknown();
  let pending = false;
  let startedAt = 0;
  for (const item of calls) {
    if (toolItemDone(item) || outcomeUnknown(item.id)) continue;
    pending = true;
    const start = toolItemStartedAt(item);
    if (start && (!startedAt || start < startedAt)) startedAt = start;
  }
  // biome-ignore lint/correctness/useExhaustiveDependencies: `startedKinds` stands for what the remembered tasks say
  const summary = useMemo(
    () =>
      items.length > 0
        ? toolActivitySummaryParts(items, (item) => startedTask(disclosureScope, item)?.kind)
        : { label: thoughtSummary(steps), phrases: [] },
    [items, steps, disclosureScope, startedKinds]
  );
  const lineSaid = useRef<HTMLSpanElement | null>(null);
  const lineSaidId = useId();
  const lineState = useLineState(line);
  // Settled changes count as soon as they land; a call still running (or
  // failed) has no counts yet, and the running readout stays its own.
  const lineCounts = useMemo(() => groupLineCounts(calls), [calls]);
  const browserPage = useMemo(() => desktopToolActivityBrowserPage(items), [items]);
  const openedPage = useMemo(() => browserOpenedPage(items), [items]);
  // An older group on a phone holds cut outputs: read them while the reader
  // rests nearby, so opening a call shows its whole output at once.
  useToolOutputPrefetch(groupRef, disclosureScope, calls);
  const details = (
    <ToolActivityDetails
      items={shown}
      disclosureKey={disclosureKey}
      mode={mode}
      scope={disclosureScope}
      liveOutput={liveOutput}
    />
  );
  const lastKey = lastShown && activityItemKey(lastShown, shown.length - 1);
  // History can prepend calls without changing the row key. Only additions after the same first call animate.
  const title = line ? (
    line(lineSaid)
  ) : (
    <React.Fragment key={calls[0] && activityItemKey(calls[0], 0)}>
      <ToolSummaryTitle summary={summary} />
      {pending && (
        <span className="sr-only" role="status">
          {t('Running')}
        </span>
      )}
      <ToolWorkingStatus startedAt={startedAt} counts={lineCounts} />
    </React.Fragment>
  );

  // What the round's calls leave under it (a page, a sign-in, a readiness card, artifacts) eases the row as its calls
  // change it.
  const leaves = (
    <HeightSeat motionKey={items}>
      {/* A page the agent opened shows its own tab; only a navigation left
          without one gets the address card. */}
      {openedPage ? (
        <BrowserPeekLine sessionId={disclosureScope} page={openedPage} />
      ) : (
        browserPage && <ToolBrowserPageCard page={browserPage} sessionId={disclosureScope} />
      )}
      <SavedSignInLines items={items} />
      <ToolComputerReadinessCard items={items} taskKey={`${disclosureScope}|${turnKey}`} />
      <TranscriptArtifacts items={items} />
    </HeightSeat>
  );
  if (made) {
    return (
      <article ref={groupRef} className="tool-activity" data-surface="desktop" data-made="true">
        {leaves}
      </article>
    );
  }

  return (
    <article
      ref={groupRef}
      className="tool-activity"
      data-surface="desktop"
      data-open={open || workOpen ? 'true' : 'false'}
      data-rendered={rendered || work.rendered ? 'true' : 'false'}
      data-line={lineState}
      // A call the model is still writing, or a thought it is still at, grows its row as a streaming reply does: not
      // announced until it is whole.
      aria-live={calls.some(isProvisionalCall) || lastShown?.streaming === true ? 'off' : undefined}
    >
      {line && <span className="sr-only" role="status" id={lineSaidId} ref={lineSaid} />}
      {work.rendered && (
        <HeightSeat
          className="tool-activity-work"
          motionKey={lastKey}
          collapsed={!workOpen}
          appear={work.appear}
          onLanded={work.onLanded}
        >
          <div className="tool-activity-work-steps" id={workId} ref={workRef}>
            {details}
          </div>
        </HeightSeat>
      )}
      {bare ? null : plain ? (
        // The line's words are read out where they are said, without its clock.
        <div className="tool-header tool-activity-header" data-disclosure="false" aria-hidden={line ? true : undefined}>
          {title}
        </div>
      ) : (
        <button
          ref={lineRef}
          type="button"
          className="tool-header tool-activity-header"
          onPointerDown={(event) => event.stopPropagation()}
          onClick={atWork ? handleToggleWork : handleToggleOpen}
          aria-expanded={atWork ? workOpen : open}
          aria-controls={atWork ? workId : contentId}
          aria-labelledby={line ? lineSaidId : undefined}
        >
          {title}
          <FoldedStepsHint folded={!open && !workOpen} scope={disclosureScope} steps={steps} />
          <span className="tool-chevron" aria-hidden="true">
            <ChevronRight size={16} />
          </span>
        </button>
      )}
      {rendered && (
        // Easing a page added above the same last step would clip that step until the list catches up.
        <HeightSeat
          className="tool-activity-reveal"
          contentClassName="tool-activity-reveal-clip"
          motionKey={lastKey}
          collapsed={!open}
          appear={appear}
          lastPart=".tool-activity-details > .tool-activity-item:last-child"
          onLanded={onLanded}
        >
          <div className="tool-activity-content" id={contentId}>
            {details}
          </div>
        </HeightSeat>
      )}
      {leaves}
    </article>
  );
}, sameToolActivityGroupProps);

function ToolBrowserPageCard({ page, sessionId }: { page: ToolActivityBrowserPage; sessionId: string }) {
  const [menu, setMenu] = useState<ScmContextMenuState | null>(null);
  const { question, press } = useLinkOpenPress();
  // What the in-app browser saw there: a screenshot leads the card (its slot
  // is reserved meanwhile); the site icon and title stand in beside it,
  // else a globe and the address.
  const identity = useBrowserPageIdentity(page.url, { preview: true });
  const [faviconSrc, onFaviconError] = useLoadableFavicon(identity?.favicon);
  // The page's screenshot is kept per session + address, so the card still has
  // its picture after a restart, before (or without) the browser seeing it again.
  const thumbnail = usePersistedThumbnail(sessionId, `browser|${page.url}`, identity?.thumbnail || undefined);
  // A picture that fails to decode gives the slot back to the placeholder.
  const [shot, onShotError] = useLoadableFavicon(thumbnail);
  if (linkOpenTarget({ sessionId, paneAvailable: browserPageRequestsAvailable() }) !== 'pane') return null;
  const favicon = faviconSrc ? (
    <img
      className="transcript-browser-page-favicon"
      src={faviconSrc}
      alt=""
      draggable={false}
      onError={onFaviconError}
    />
  ) : null;
  // The thumbnail slot is always there at its final size: a quiet placeholder
  // until the picture arrives (or when it cannot be decoded), then the picture
  // in the same box, so the card never changes size when it loads.
  const body = (
    <>
      <span className="transcript-browser-page-thumb" aria-hidden="true">
        {shot ? (
          <img src={shot} alt="" draggable={false} onError={onShotError} />
        ) : (
          <Globe size={18} className="transcript-browser-page-thumb-empty" />
        )}
      </span>
      <span className="transcript-browser-page-copy" title={page.url}>
        <span className="transcript-browser-page-site">
          {favicon ?? <Globe size={14} aria-hidden="true" />}
          <span>{page.host}</span>
        </span>
        <b>{identity?.title || page.host}</b>
        {page.path && <small>{page.path}</small>}
      </span>
    </>
  );
  const pageMenu = (point: { x: number; y: number }) =>
    setMenu(webLinkMenu(sessionId, page.url, identity?.title || page.host, point, 'inside'));
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: wrapper only catches context-menu requests (right-click / menu key) bubbling from its child controls.
    <div
      className="transcript-browser-page"
      onContextMenu={(event) => {
        event.preventDefault();
        pageMenu(pointerMenuPoint(event));
      }}
      onKeyDown={(event) => {
        if (!isContextMenuKey(event)) return;
        event.preventDefault();
        pageMenu(elementMenuPoint(event.currentTarget));
      }}
    >
      {menu && <ScmContextMenu state={menu} onClose={() => setMenu(null)} />}
      {question}
      {body}
      <button
        type="button"
        className="transcript-browser-page-open"
        onPointerDown={(event) => event.stopPropagation()}
        onClick={(event) => {
          const other = event.ctrlKey || event.metaKey;
          const inside = () => requestBrowserPage(sessionId, page.url);
          const defaultApp = () => openWebLinkInSystemBrowser(sessionId, page.url);
          if (webLinkOpensEitherWay(sessionId, page.url)) press({ inside, defaultApp }, event.currentTarget, other);
          else if (other) defaultApp();
          else inside();
        }}
        // Windows middle-click autoscroll swallows auxclick unless the press is cancelled.
        onMouseDown={(event) => {
          if (event.button === 1) event.preventDefault();
        }}
        onAuxClick={(event) => {
          if (event.button !== 1) return;
          event.preventDefault();
          openWebLinkInSystemBrowser(sessionId, page.url);
        }}
      >
        {t('Open')}
      </button>
    </div>
  );
}

/** A call the model has started and not committed (the core stamps its live card `provisional`). */
function isProvisionalCall(item: TranscriptItem): boolean {
  return item.provisional === true || flattenedToolActivityItems([item]).some((member) => member.provisional === true);
}

/** A call's row, by the id of the row it stands for (`rowId` on a card's member): the same from its first live card to
 *  its stored row, whatever provider id the call takes on the way. */
function activityItemKey(item: TranscriptItem, index: number): string {
  return String(item.rowId ?? item.id ?? `${String(item.name || 'tool')}:${index}`);
}

function disclosureChildKey(parent: string, id: string): string {
  return parent ? `${parent}:item:${id}` : '';
}

/** One row per call, in call order, the model's thoughts where they came: the group
 *  summary above is the only roll-up. */
function ToolActivityDetails({
  items,
  disclosureKey,
  mode,
  scope,
  liveOutput,
}: {
  items: readonly TranscriptItem[];
  disclosureKey: string;
  mode: ToolActivityExpansion;
  scope: string;
  liveOutput?: LiveShellOutput;
}) {
  const contentId = useId();
  const outputs = useMemo(() => liveOutput && callShellOutputs(liveOutput), [liveOutput]);
  useEffect(() => outputs?.follow(), [outputs]);
  const running = (outputs ? items : []).flatMap((item, index) =>
    !isThought(item) && !toolItemDone(item) && desktopToolActivityCategory(item.name, item.args) === 'Shell'
      ? [activityItemKey(item, index)]
      : []
  );
  const runningKey = running.join('\0');
  // biome-ignore lint/correctness/useExhaustiveDependencies: `runningKey` says which calls run
  const outputOf = useMemo(() => outputs?.run(running), [outputs, runningKey]);
  return (
    <div className="tool-activity-details">
      {items.map((item, index) => {
        const key = activityItemKey(item, index);
        if (isThought(item)) {
          return (
            <ThoughtItem key={key} item={item} disclosureKey={disclosureChildKey(disclosureKey, key)} scope={scope} />
          );
        }
        return (
          <ToolActivityItem
            key={key}
            item={item}
            disclosureKey={disclosureChildKey(disclosureKey, key)}
            defaultOpen={toolActivityCallExpands(item, mode)}
            contentId={`${contentId}-item-${index}`}
            scope={scope}
            liveOutput={outputOf?.get(key)}
          />
        );
      })}
    </div>
  );
}

const LazyToolMarkdownBody = lazy(preloadMarkdownBody);
let loadedToolMarkdownBody: Awaited<ReturnType<typeof preloadMarkdownBody>>['default'] | null = null;
let toolMarkdownWarm: Promise<void> | null = null;

/** Loads the rich renderer once, when a transcript starts, and keeps the
 *  component: a body mounted afterwards draws rendered at once instead of
 *  showing its raw text for the first time and swapping. */
function warmToolMarkdownBody(): Promise<void> {
  toolMarkdownWarm ||= preloadMarkdownBody().then(
    (module) => {
      loadedToolMarkdownBody = module.default;
    },
    () => {
      toolMarkdownWarm = null;
    }
  );
  return toolMarkdownWarm;
}

function ToolMarkdownBody(props: React.ComponentProps<typeof LazyToolMarkdownBody>) {
  const Loaded = loadedToolMarkdownBody;
  return Loaded ? <Loaded {...props} /> : <LazyToolMarkdownBody {...props} />;
}

function structuredKindLabel(kind: string): string {
  if (kind === 'questions') return TOOL_DETAIL_LABELS.questions;
  return kind === 'todos' ? TOOL_DETAIL_LABELS.todos : TOOL_DETAIL_LABELS.plan;
}

function ToolActivityRichBody({ text, fallbackClassName }: { text: string; fallbackClassName: string }) {
  const fallback = (
    <pre className={fallbackClassName} data-transcript-pending="">
      {text}
    </pre>
  );
  return (
    <div className="markdown tool-activity-markdown">
      <StreamingMarkdownFallbackContext.Provider value={fallback}>
        <Suspense fallback={fallback}>
          <ToolMarkdownBody text={text} copyControl={CopyControl} />
        </Suspense>
      </StreamingMarkdownFallbackContext.Provider>
    </div>
  );
}

function ToolActivityBody({ text, className }: { text: string; className: string }) {
  if (!toolActivityLooksMarkdown(text)) return <pre className={className}>{text}</pre>;
  return <ToolActivityRichBody text={text} fallbackClassName={className} />;
}

/** The closed row already carries this outcome: what a search found, or +/- chips. */
function rowShowsOutcome(presentation: ToolActivityPresentation): boolean {
  return (
    presentation.category === 'Search' ||
    (splitLineDeltaTokens(presentation.resultLabel) as DetailLinePart[]).some((part) => part.delta)
  );
}

function verbMetaLine(presentation: ToolActivityPresentation): string {
  return toolActivityMetaLine({ ...presentation, resultLabel: '', fields: [], fieldsInline: false });
}

export function toolActivityMetaLine(presentation: ToolActivityPresentation): string {
  const verb = presentation.verb.trim().toLocaleLowerCase();
  // The row already opens with its verb: a part that only repeats it ("Run ·
  // Running") adds nothing.
  const repeatsVerb = (part: string) => {
    const text = part.toLocaleLowerCase();
    return Boolean(verb) && (text === verb || text.startsWith(`${verb} `));
  };
  // A non-neutral outcome carries the meta's status itself
  // (toolActivityOutcomeText); the meta line keeps only what is left.
  const outcomeShown = presentation.tone !== 'neutral' && Boolean(presentation.resultLabel);
  const parts = [
    ...(outcomeShown ? [] : presentation.metaText.split(' · ').filter((part) => !repeatsVerb(part))),
    presentation.tone === 'neutral' && !rowShowsOutcome(presentation) ? presentation.resultLabel : '',
    ...(presentation.fieldsInline ? presentation.fields.map((field) => `${field.label} ${field.value}`) : []),
  ]
    .filter(Boolean)
    .map(shortMachineId);
  // The subject already says what a part repeats.
  const subject = shortMachineId(presentation.subject).toLocaleLowerCase();
  const inSubject = new Set([subject, ...subject.split(' · ')]);
  return [...new Set(parts)].filter((part) => !inSubject.has(part.toLocaleLowerCase())).join(' · ');
}

/** A failed row reads outcome first, then the time it took: "실패 · 종료 1 · 4.6초". */
export function toolActivityOutcomeText(presentation: ToolActivityPresentation): string {
  const outcome = shortMachineId(presentation.resultLabel);
  const verb = presentation.verb.trim().toLocaleLowerCase();
  const subject = shortMachineId(presentation.subject).toLocaleLowerCase();
  const skip = new Set([verb, subject, ...subject.split(' · '), ...outcome.toLocaleLowerCase().split(' · ')]);
  const rest = presentation.metaText
    .split(' · ')
    .map(shortMachineId)
    .filter((part) => part && !skip.has(part.toLocaleLowerCase()));
  return [...new Set([outcome, ...rest])].join(' · ');
}

export function ToolRowOutcome({
  presentation,
  metaBesideVerb = !presentation.hasDetails,
}: {
  presentation: ToolActivityPresentation;
  metaBesideVerb?: boolean;
}) {
  // A row that cannot open, or names no subject, has nowhere else to keep its
  // status: it rides here, beside the verb ("실행 · 완료").
  if ((metaBesideVerb || presentation.metaOnRow) && presentation.tone === 'neutral' && presentation.metaText) {
    const meta = verbMetaLine(presentation);
    if (meta) return <span className="tool-activity-item-result">{meta}</span>;
  }
  if (!presentation.resultLabel) return null;
  // A file change says its lines once, in the pill beside its name.
  if (presentation.diffCounts && presentation.tone === 'neutral') return null;
  // A failed command's row stays one short line: its red verb already says it
  // failed, so the row adds only the exit ("종료 코드 2"); the error itself
  // (often a long interpreter path) is in the output below.
  if (presentation.command && presentation.tone === 'error' && !presentation.metaOnRow) {
    return <span className="tool-activity-item-result">{presentation.outputNote || t('Failed')}</span>;
  }
  if (presentation.tone !== 'neutral') {
    const text = toolActivityOutcomeText(presentation);
    const reason = presentation.outcomeReason;
    const at = reason ? text.indexOf(reason) : -1;
    // The status, exit and time stay whole; only the reason gives way.
    if (at < 0) return <span className="tool-activity-item-result">{text}</span>;
    return (
      <span className="tool-activity-item-result" data-reason="true">
        <span className="tool-activity-item-chips">{text.slice(0, at)}</span>
        <span className="tool-activity-item-reason">{reason}</span>
        <span className="tool-activity-item-chips">{text.slice(at + reason.length)}</span>
      </span>
    );
  }
  if (presentation.category === 'Search')
    return <span className="tool-activity-item-result">{presentation.resultLabel}</span>;
  const deltas = (splitLineDeltaTokens(presentation.resultLabel) as DetailLinePart[]).filter((part) => part.delta);
  if (!deltas.length) return null;
  return (
    <span className="tool-activity-item-result">
      {deltas.map((part, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: tokens of one label string; the position is the identity.
        <em key={index} data-delta={part.delta}>
          {part.text}
        </em>
      ))}
    </span>
  );
}

/** A `terminal` run's row (option A of the terminal mockup): the verb shines
 *  while the command runs, "Done" once it ended, and the row ends with the
 *  state's dot and "View", which opens the dock on the run's tab. */
function TerminalRunHeader({
  terminalRun: run,
  sessionId,
  ...header
}: Omit<Parameters<typeof renderToolActivityHeader>[0], 'run'> & {
  terminalRun: ToolActivityTerminalRun;
  sessionId: string;
}) {
  const available = useSyncExternalStore(
    onTerminalCommandAvailabilityChanged,
    terminalCommandRequestsAvailable,
    terminalCommandRequestsAvailable
  );
  useSyncExternalStore(subscribeTerminalRuns, terminalRunsVersion, terminalRunsVersion);
  const activity = useSyncExternalStore(
    subscribeTerminalActivity,
    getTerminalActivityStates,
    getTerminalActivityStates
  );
  const { startedAt } = header;
  useEffect(
    () => noteTerminalRun(sessionId, run.terminalId, run.id, startedAt),
    [sessionId, run.terminalId, run.id, startedAt]
  );
  if (!sessionId || sessionId === 'new-task' || !available) return renderToolActivityHeader(header);
  const state = terminalRunState(activity.get(run.terminalId), isLatestTerminalRun(sessionId, run.terminalId, run.id));
  return renderToolActivityHeader({
    ...header,
    run: {
      state,
      end: (
        <span className="tool-activity-item-end">
          {state && (
            <i className={`terminal-run-dot is-${state}`} role="status" aria-label={terminalRunStateLabel(state)} />
          )}
          <button
            type="button"
            className="tool-activity-item-view"
            aria-label={t('View terminal: {{command}}', { command: run.command })}
            onPointerDown={(event) => event.stopPropagation()}
            onClick={(event) => {
              event.stopPropagation();
              revealSessionTerminalTab(sessionId, run.terminalId);
            }}
          >
            {t('View')}
          </button>
        </span>
      ),
    },
  });
}

function renderToolActivityHeader({
  presentation,
  open,
  onToggle,
  contentId,
  startedAt,
  run,
}: {
  presentation: ToolActivityPresentation;
  open: boolean;
  onToggle: () => void;
  contentId: string;
  startedAt: number;
  /** A terminal run's live state and the controls ending its row. */
  run?: { state: TerminalRunState | null; end: ReactNode };
}) {
  // The row is a plain container: the disclosure is a stretched sibling
  // button and the file link a separate button, so controls never nest.
  // Clicks on the row's text reach the container and toggle like before.
  const metaLine = presentation.hasDetails ? toolActivityMetaLine(presentation) : '';
  let outcome: ReactNode;
  if (run?.state === 'finished') outcome = <span className="tool-activity-item-result">{t('Done')}</span>;
  else if (run?.state === 'running') outcome = <ToolWorkingStatus startedAt={startedAt} />;
  else {
    outcome = (
      <ToolRowOutcome
        presentation={presentation}
        metaBesideVerb={!presentation.hasDetails || !presentation.headerSubject}
      />
    );
  }
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the stretched sibling button is the keyboard path; this click only widens the target.
    // biome-ignore lint/a11y/useKeyWithClickEvents: same as above.
    <div
      className="tool-header tool-activity-item-header"
      title={[presentation.title, presentation.subject, presentation.resultLabel, metaLine].filter(Boolean).join(' · ')}
      data-disclosure={presentation.hasDetails ? 'true' : 'false'}
      onPointerDown={(event) => event.stopPropagation()}
      onClick={presentation.hasDetails ? onToggle : undefined}
    >
      {presentation.hasDetails && (
        <button
          type="button"
          className="tool-activity-item-toggle"
          aria-label={[presentation.verb, presentation.headerSubject].filter(Boolean).join(' ')}
          aria-expanded={open}
          aria-controls={contentId}
          onClick={(event) => {
            event.stopPropagation();
            onToggle();
          }}
        />
      )}
      <span className="tool-title tool-activity-item-title">
        <b>{run?.state === 'running' ? <TextShimmer text={presentation.verb} /> : presentation.verb}</b>
        {presentation.headerSubject && (
          <small data-kind={presentation.subjectKind}>
            {presentation.subjectIsTarget ? (
              <LocalPathMention path={presentation.targetPath} line={presentation.targetLine}>
                {presentation.headerSubject}
              </LocalPathMention>
            ) : (
              presentation.headerSubject
            )}
          </small>
        )}
      </span>
      <ToolDiffCounts counts={presentation.diffCounts} />
      {outcome}
      {presentation.pending && <ToolWorkingStatus startedAt={startedAt} />}
      {presentation.pending && (
        <span className="sr-only" role="status">
          {t('Running')}
        </span>
      )}
      {presentation.hasDetails && (
        <span className="tool-chevron" aria-hidden="true">
          <ChevronRight size={16} />
        </span>
      )}
      {run?.end}
    </div>
  );
}

// Every box a preview may cut short: plates and plain output. A command is
// always shown whole.
const PREVIEW_CUT_SELECTOR = '.tool-panel:not([data-kind="command"]) > .tool-panel-body, .tool-activity-item-output';

/** A command run: the command sits in its own framed box, highlighted as
 *  shell, and what it printed follows as plain terminal text below the box.
 *  While running, its last five output lines stream live in the same region. */
function renderToolActivityTerminal(
  presentation: ToolActivityPresentation,
  outputText: string,
  full: ToolActivityPresentation,
  liveTail: string
) {
  const shownOutput = outputText || liveTail;
  const live = !outputText && Boolean(liveTail);
  return (
    <section className="tool-activity-item-section tool-activity-terminal">
      <ToolPanel kind="command" copyValue={[full.command, full.outputText || liveTail].filter(Boolean).join('\n\n')}>
        <span className="tool-terminal-prompt" aria-hidden="true">
          $
        </span>
        <ToolCommand command={presentation.command} />
      </ToolPanel>
      {shownOutput &&
        (live ? (
          <pre
            className="tool-activity-item-output tool-terminal-output"
            data-live-tail="true"
            role="log"
            aria-label={t('Output')}
          >
            {shownOutput}
          </pre>
        ) : (
          <pre className="tool-activity-item-output tool-terminal-output" data-scrollable>
            {shownOutput}
          </pre>
        ))}
      {!shownOutput && !presentation.pending && presentation.tone === 'neutral' && !presentation.taskId && (
        <p className="tool-activity-item-note">{t('No output')}</p>
      )}
    </section>
  );
}

function renderToolActivityStructured(presentation: ToolActivityPresentation) {
  return (
    <section className="tool-activity-item-section">
      <span>{structuredKindLabel(presentation.structuredKind)}</span>
      <div className="tool-activity-structured-list">
        {presentation.structuredRows.map((row, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: row text can repeat; the position within the list is the identity.
          <div className="tool-activity-structured-row" data-status={row.status} key={`${row.text}:${index}`}>
            <span className="tool-activity-structured-marker" aria-hidden="true">
              {toolActivityIsCompleted(row.status) ? '✓' : '○'}
            </span>
            {presentation.structuredKind === 'questions' ? (
              <span className="tool-activity-structured-question">
                <span className="tool-activity-structured-content">{row.text}</span>
                {row.answer && (
                  <span className="tool-activity-structured-answer">
                    <span>{TOOL_DETAIL_LABELS.answer}</span>
                    {row.answer}
                  </span>
                )}
              </span>
            ) : (
              <span className="tool-activity-structured-content">{row.text}</span>
            )}
          </div>
        ))}
      </div>
    </section>
  );
}

function renderToolActivityReplacement(presentation: ToolActivityPresentation, full: ToolActivityPresentation) {
  const sides = [
    { kind: 'before', label: TOOL_DETAIL_LABELS.before, text: presentation.beforeText, copy: full.beforeText },
    { kind: 'after', label: TOOL_DETAIL_LABELS.after, text: presentation.afterText, copy: full.afterText },
  ];
  return (
    <section className="tool-activity-item-section tool-activity-replacement">
      {sides.map((side) => (
        <ToolPanel
          className="tool-activity-replacement-block"
          kind={side.kind}
          label={side.label}
          copyValue={side.copy}
          key={side.kind}
        >
          <ToolCode rows={toolCodeRowsPlain(side.text)} language={presentation.replacementLanguage} />
        </ToolPanel>
      ))}
    </section>
  );
}

/** A tool's own result: file rows, JSON, a rendered answer, or plain text. */
function renderToolActivityOutput(
  presentation: ToolActivityPresentation,
  outputText: string,
  full: ToolActivityPresentation,
  richOutput: boolean
) {
  const className = 'tool-activity-item-section tool-activity-item-result-block';
  if (presentation.entries.length > 0) {
    return (
      <ToolPanel className={className} kind="files" copyValue={full.outputText}>
        <ToolFileList entries={presentation.entries} />
        {presentation.entryNotes.length > 0 && (
          <pre className="tool-activity-item-output tool-file-notes">{presentation.entryNotes.join('\n')}</pre>
        )}
      </ToolPanel>
    );
  }
  if (presentation.outputLanguage) {
    return (
      <ToolPanel className={className} kind="code" copyValue={full.outputText}>
        <ToolCode rows={toolCodeRowsPlain(presentation.outputText)} language={presentation.outputLanguage} />
      </ToolPanel>
    );
  }
  if (richOutput) {
    return (
      <ToolPanel className={className} bare copyValue={full.outputText}>
        <ToolActivityRichBody text={presentation.outputText} fallbackClassName="tool-activity-item-output" />
      </ToolPanel>
    );
  }
  return (
    <ToolPanel className={className} kind="text" copyValue={full.outputText}>
      <pre className="tool-activity-item-output">{outputText}</pre>
    </ToolPanel>
  );
}

function renderToolActivityFields(presentation: ToolActivityPresentation) {
  return (
    <section className="tool-activity-item-section">
      <span>{TOOL_DETAIL_LABELS.arguments}</span>
      <dl className="tool-activity-item-fields">
        {presentation.fields.map((field) => (
          <React.Fragment key={field.key}>
            <dt>{field.label}</dt>
            <dd>{field.value}</dd>
          </React.Fragment>
        ))}
      </dl>
    </section>
  );
}

/** A file change: its full path on one quiet line (copy at the far right; the
 *  path opens the side diff pane where there is one), then the diff in its
 *  own outlined frame that scrolls under the fixed path line. */
function renderToolActivityDiff(patch: string, full: ToolActivityPresentation, onOpenDiff: (() => void) | null) {
  const path = full.targetPath || diffTargetPath(full.diffPatch);
  return (
    <section className="tool-activity-item-section tool-diff-block">
      <div className="tool-diff-path">
        {onOpenDiff ? (
          <button type="button" className="tool-diff-path-link" title={t('View changes')} onClick={onOpenDiff}>
            {path}
          </button>
        ) : (
          <span className="tool-diff-path-text">{path}</span>
        )}
        <CopyControl
          value={full.diffPatch}
          label="Copy diff for {{value0}}"
          labelOptions={{ value0: path }}
          className="tool-detail-copy"
        />
      </div>
      <div className="tool-diff-frame">
        <CodeDiff patch={patch} target={full.targetPath} />
      </div>
    </section>
  );
}

// Every detail section a tool item can carry: command output, structured rows,
// a preview, a before/after replacement, arguments, a diff, and plain output.
function renderToolActivityDetails(
  full: ToolActivityPresentation,
  contentId: string,
  onShowMore: (() => void) | null,
  onOpenDiff: (() => void) | null,
  footer: ReactNode,
  mode: ToolActivityPreviewMode | null,
  richOutput: boolean,
  liveTail: string,
  /** How the body's height eases: opened or closed in place, and as what it shows changes. */
  seat: Pick<HeightSeatProps, 'motionKey' | 'collapsed' | 'appear' | 'onLanded'>
) {
  const capped = mode === 'height' ? capPresentation(full) : null;
  const presentation = capped ? capped.view : full;
  const output = mode === 'lines' ? previewOutputLines(full.outputText) : { text: presentation.outputText, hidden: 0 };
  // What a command printed stands right under it: the row's outcome only repeats a line of that.
  const repeated =
    full.command && full.tone === 'neutral' && full.outputText.replace(/\s+/g, ' ').includes(full.resultLabel);
  const rawMetaLine = toolActivityMetaLine(repeated ? { ...full, resultLabel: '' } : full);
  const headerAlreadyShowsMeta =
    (full.metaOnRow || !full.headerSubject) &&
    full.tone === 'neutral' &&
    Boolean(full.metaText) &&
    rawMetaLine === verbMetaLine(full);
  const metaLine = [headerAlreadyShowsMeta ? '' : rawMetaLine, full.taskId].filter(Boolean).join(' · ');
  return (
    <HeightSeat
      className="tool-activity-item-body"
      contentClassName="tool-activity-item-body-inner"
      id={contentId}
      {...seat}
    >
      <ToolActivityPreview
        mode={mode}
        hiddenLines={output.hidden}
        truncated={Boolean(capped?.cut)}
        onShowMore={onShowMore}
        metaLine={metaLine}
        footer={footer}
      >
        {presentation.targets.length > 0 && presentation.sections.length === 0 && (
          <section className="tool-activity-item-section">
            <span>{TOOL_DETAIL_LABELS.targets}</span>
            <ul className="tool-activity-targets">
              {presentation.targets.map((target, index) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: targets can repeat; the position within the list is the identity.
                <li key={`${target}:${index}`}>{target}</li>
              ))}
            </ul>
          </section>
        )}
        {presentation.structuredRows.length > 0 && renderToolActivityStructured(presentation)}
        {presentation.promptText && (
          <ToolPanel
            className="tool-activity-item-section"
            kind="prose"
            label={TOOL_DETAIL_LABELS.prompt}
            copyValue={full.promptText}
          >
            <ToolActivityBody text={presentation.promptText} className="tool-activity-item-prompt" />
          </ToolPanel>
        )}
        {presentation.sections.length > 0 && (
          <ToolPanel
            className="tool-activity-item-section tool-activity-item-result-block"
            kind="code"
            copyValue={presentation.sectionCopyText}
          >
            <ToolSections sections={presentation.sections} />
          </ToolPanel>
        )}
        {(presentation.beforeText || presentation.afterText) && renderToolActivityReplacement(presentation, full)}
        {presentation.fields.length > 0 && !presentation.fieldsInline && renderToolActivityFields(presentation)}
        {presentation.command && renderToolActivityTerminal(presentation, output.text, full, liveTail)}
        {presentation.outputNote && !(presentation.command && presentation.tone === 'error') && (
          // A failed command's exit already stands on its row.
          <p className="tool-activity-item-note">{presentation.outputNote}</p>
        )}
        {presentation.diffPatch && renderToolActivityDiff(presentation.diffPatch, full, onOpenDiff)}
        {presentation.outputText &&
          !presentation.command &&
          presentation.sections.length === 0 &&
          renderToolActivityOutput(presentation, output.text, full, richOutput)}
        {presentation.outputNotice && <p className="tool-activity-item-note">{presentation.outputNotice}</p>}
      </ToolActivityPreview>
    </HeightSeat>
  );
}

/** A call the expansion setting opened shows a preview: a command whole and
 *  five lines of its output, or a capped height for anything else. A
 *  quiet "… +N lines" note under it lifts the cap, as does opening by hand. */
function ToolActivityPreview({
  mode,
  hiddenLines,
  truncated,
  onShowMore,
  metaLine,
  footer,
  children,
}: {
  mode: ToolActivityPreviewMode | null;
  hiddenLines: number;
  truncated: boolean;
  onShowMore: (() => void) | null;
  metaLine: string;
  footer: ReactNode;
  children: ReactNode;
}) {
  const frameRef = useRef<HTMLDivElement>(null);
  const [clipped, setClipped] = useState(false);
  useLayoutEffect(() => {
    const frame = frameRef.current;
    const content = frame?.firstElementChild;
    if (!mode || !frame || !content) {
      setClipped(false);
      return;
    }
    // Each box the preview actually cuts is marked, so only it fades out.
    // All geometry is read first, then attributes are written, and only
    // where the value changed, so no read forces a layout the writes dirtied.
    const measure = () => {
      const elements = [...frame.querySelectorAll(PREVIEW_CUT_SELECTOR)];
      const cuts = elements.map((element) => element.scrollHeight > element.clientHeight + 1);
      elements.forEach((element, index) => {
        if (element.hasAttribute('data-preview-cut') !== cuts[index]) {
          element.toggleAttribute('data-preview-cut', cuts[index]);
        }
      });
      setClipped(cuts.includes(true));
    };
    if (typeof ResizeObserver !== 'function') {
      measure();
      return;
    }
    // Its first delivery lands before paint, so it is the initial measure.
    const observer = new ResizeObserver(measure);
    observer.observe(frame);
    observer.observe(content);
    return () => observer.disconnect();
  }, [mode]);
  const more = Boolean(mode && onShowMore && (hiddenLines > 0 || truncated || clipped));
  return (
    <>
      {metaLine && <p className="tool-activity-item-meta">{metaLine}</p>}
      <div className="tool-activity-preview" data-clamped={mode ?? 'false'} ref={frameRef}>
        <div>{children}</div>
      </div>
      {more && onShowMore && (
        <button
          type="button"
          className="tool-activity-preview-more"
          onPointerDown={(event) => event.stopPropagation()}
          onClick={onShowMore}
        >
          {hiddenLines > 0 ? t('… +{{lines}} lines', { lines: hiddenLines }) : t('… Show more')}
        </button>
      )}
      {footer}
    </>
  );
}

/** A call a server window lost the result of with its link: it says so
 *  instead of running forever, and is never run again. Unknown is not failed:
 *  the row takes the warning tone. */
function outcomeUnknownPresentation(base: ToolActivityPresentation): ToolActivityPresentation {
  return { ...base, pending: false, tone: 'warning', resultLabel: t('Interrupted'), outcomeReason: '' };
}

/** Where the working line stands while the turn is at work in this group: `now` in its header, `away` elsewhere; `over` once
 *  the turn has gone on from it, undefined where it was not seen at work. */
function useLineState(line: WorkingLine | null | undefined): 'now' | 'away' | 'over' | undefined {
  const stood = useRef(false);
  if (line !== undefined) {
    stood.current = true;
    return line ? 'now' : 'away';
  }
  return stood.current ? 'over' : undefined;
}

/** Whether the group the turn is at work in stands open over its header, which `hosts` the turn's line or not (`running`).
 *  What the turn does next opens in place once its group has come: with the row, it would stand there at its full height at
 *  once. One that `standsOpen` under its header as it comes is left there. Once the turn is at work there no more the group
 *  folds, unless it `stays` then: it stands open until the reader folds it. */
function useWorkOverLine(
  sessionId: string,
  turnKey: string,
  disclosureKey: string,
  { hosts, running, standsOpen, stays }: { hosts: boolean; running: boolean; standsOpen: boolean; stays: () => boolean }
): [open: boolean, toggle: () => void] {
  const [opened, toggle] = useOpenedWork(sessionId, turnKey);
  const [entered, setEntered] = useState(() => !lineStands(sessionId));
  useLayoutEffect(() => setEntered(true), []);
  const [kept, toggleKept, , keep] = useRememberedDisclosure(disclosureKey && `${disclosureKey}:work`);
  const stoodOpen = useRef(false);
  const atWork = hosts || running;
  const working = atWork && opened && entered && (hosts || stoodOpen.current || !standsOpen);
  const left = !atWork && (kept || (stoodOpen.current && stays()));
  useLayoutEffect(() => {
    stoodOpen.current = working;
    if (left && !kept) keep();
  });
  return [working || left, left ? toggleKept : toggle];
}

/** Whether the reader is at something in `steps`: text selected, the focus, words they scrolled back in, or a transcript
 *  scrolled up to them. */
function inUse(steps: HTMLElement | null): boolean {
  if (!steps?.isConnected) return false;
  const selection = document.getSelection();
  if (selection && !selection.isCollapsed && selection.containsNode(steps, true)) return true;
  if (steps.contains(document.activeElement) || steps.querySelector('.thought-words[data-left]')) return true;
  const view = steps.closest<HTMLElement>('.transcript');
  if (!view || standsAtEnd(scrollMetrics(view))) return false;
  const { top, bottom } = steps.getBoundingClientRect();
  const port = view.getBoundingClientRect();
  return bottom > port.top && top < port.bottom;
}

/** Says of a folded group that what it holds matches the open find: the thought under way, as far as it has come. */
function FoldedStepsHint({
  folded,
  scope,
  steps,
}: {
  folded: boolean;
  scope: string;
  steps: readonly TranscriptItem[];
}) {
  const finding = useContext(ConversationFindQueryContext) !== '';
  const last = steps.at(-1);
  const heard = useLiveThought(scope, folded && finding && isThought(last) ? last : undefined, wholeThought);
  return (
    <FoldedFindHint folded={folded} text={() => toolItemsFindText(heard ? [...steps.slice(0, -1), heard] : steps)} />
  );
}

/** Memoized: a group draws its calls again whenever one of them changes, and a call whose row did not change keeps it. */
const ToolActivityItem = React.memo(ToolActivityItemRow);

/** One of the model's thoughts among its calls: each of its parts a row that stands open. */
const ThoughtItem = React.memo(function ThoughtItem({
  item,
  disclosureKey,
  scope,
}: {
  item: TranscriptItem;
  disclosureKey: string;
  scope: string;
}) {
  const heard = useLiveThought(scope, item, wholeThought) ?? item;
  const [asked, setAsked] = useState(false);
  const whole = useFullToolOutput(scope, heard, asked);
  const live = heard.streaming === true;
  const text = String((typeof whole.item.result === 'string' ? whole.item.result : heard.text) ?? '');
  const [read] = useState(thoughtReader);
  const parts = useMemo(() => read(text, live), [read, text, live]);
  // What a host that cannot be asked cut off is not offered.
  const load = whole.copyPending ? whole.load : null;
  return parts.map((part, index) => {
    const rest = index === parts.length - 1 ? load : null;
    return (
      <ThoughtPartItem
        // biome-ignore lint/suspicious/noArrayIndexKey: a thought only grows at its end; a part's place is its identity.
        key={index}
        part={part}
        live={live && index === parts.length - 1}
        disclosureKey={disclosureChildKey(disclosureKey, String(index))}
        more={rest ? fullOutputButtonLabel(whole, t('Show more')) : ''}
        waiting={whole.loading}
        onMore={
          rest
            ? () => {
                setAsked(true);
                rest();
              }
            : undefined
        }
      />
    );
  });
});

const wholeThought = (item: TranscriptItem): TranscriptItem => item;

/** A thought's heading over its words, eight lines of them until the reader asks for the rest. Of the one that still comes
 *  the end is in view, and the words before it a scroll away. */
const ThoughtPartItem = React.memo(function ThoughtPartItem({
  part,
  live,
  disclosureKey,
  more,
  waiting,
  onMore,
}: {
  part: ThoughtPart;
  live: boolean;
  disclosureKey: string;
  /** The rest of the words is not here: what the button that asks for them says. */
  more: string;
  waiting: boolean;
  onMore?: () => void;
}) {
  const [open, , , keepOpen] = useRememberedDisclosure(disclosureKey);
  const itemRef = useRef<HTMLElement | null>(null);
  const { onLanded, announce } = useToolActivityDisclosure(open, itemRef);
  const [came] = useState(live);
  const wordsRef = useClampedWords(!open, came, part);
  const showMore = () => {
    if (!open) {
      announce(true);
      keepOpen();
    }
    onMore?.();
  };
  return (
    <article ref={itemRef} className="tool-activity-item neutral thought-item">
      {part.title && (
        <div className="tool-header tool-activity-item-header" data-disclosure="false">
          <span className="tool-title tool-activity-item-title">
            <b>{part.title}</b>
          </span>
        </div>
      )}
      {part.paragraphs.length > 0 && (
        <HeightSeat motionKey={live ? part : open} onLanded={onLanded}>
          <div
            ref={wordsRef}
            className="tool-activity-item-prompt thought-words"
            data-short={open ? undefined : ''}
            data-came={came ? '' : undefined}
          >
            {part.paragraphs.map((paragraph, index) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: a thought only grows at its end; a paragraph's place is its identity.
              <ThoughtParagraph key={index} text={paragraph} />
            ))}
          </div>
          {!live && (!open || more) && (
            <button
              type="button"
              className="thought-more"
              data-rest={more ? '' : undefined}
              disabled={open && waiting}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={showMore}
            >
              {open ? more : t('Show more')}
            </button>
          )}
        </HeightSeat>
      )}
    </article>
  );
});

/** A paragraph that grows at its end: what is there already is left alone, so a selection in it holds. */
function ThoughtParagraph({ text }: { text: string }) {
  const ref = useRef<HTMLParagraphElement | null>(null);
  const [first] = useState(text);
  useLayoutEffect(() => {
    const words = ref.current?.firstChild as Text | null | undefined;
    if (!words || words.data === text) return;
    const same = text.startsWith(words.data) ? words.length : words.data.startsWith(text) ? text.length : 0;
    words.replaceData(same, words.length - same, text.slice(same));
  }, [text]);
  return <p ref={ref}>{first}</p>;
}

/** How far the words fade out at a side that is cut (13-tool-cards.css). */
const FADED_PX = 20;

/** Marks a box of words that is cut short (`data-cut`: the sides that are). One whose words `came` in here keeps their end
 *  in view until the reader scrolls back in it (`data-left`), and again once they are at the end. The open find takes the
 *  box to its first match, once: from there it is the reader's. Marked in the page itself, before it is painted: the button
 *  under the box comes and goes with the mark. */
function useClampedWords(short: boolean, came: boolean, part: ThoughtPart) {
  const ref = useRef<HTMLDivElement | null>(null);
  const atEnd = useRef(came);
  const top = useRef(0);
  const query = useContext(ConversationFindQueryContext);
  const found = useRef('');
  const measure = useCallback(() => {
    const box = ref.current;
    if (!box) return;
    const cut = short && box.scrollHeight > box.clientHeight + 1;
    if (cut && atEnd.current) box.scrollTop = box.scrollHeight;
    const above = box.scrollTop > END_TOLERANCE_PX;
    const below = box.scrollHeight - box.clientHeight - box.scrollTop > END_TOLERANCE_PX;
    if (cut) box.dataset.cut = above && below ? 'both' : above ? 'start' : 'end';
    else delete box.dataset.cut;
    box.toggleAttribute('data-left', cut && came && !atEnd.current);
  }, [came, short]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `part` is the words searched and measured
  useLayoutEffect(() => {
    const box = ref.current;
    if (!query) found.current = '';
    else if (box && short && found.current !== query) {
      const hit = firstMatchIn(box, query)?.getBoundingClientRect();
      if (hit) {
        const lines = box.getBoundingClientRect();
        found.current = query;
        atEnd.current = false;
        if (hit.top < lines.top + FADED_PX || hit.bottom > lines.bottom - FADED_PX)
          box.scrollTop += (hit.top + hit.bottom - lines.top - lines.bottom) / 2;
        top.current = box.scrollTop;
      }
    }
    measure();
  }, [measure, part, query, short]);
  useEffect(() => {
    const box = ref.current;
    if (!box || !came) return;
    const onScroll = () => {
      // Put there by the find, not by the reader.
      if (box.scrollTop === top.current) return;
      if (box.scrollHeight - box.clientHeight - box.scrollTop <= END_TOLERANCE_PX) atEnd.current = true;
      else if (box.scrollTop < top.current) atEnd.current = false;
      top.current = box.scrollTop;
      measure();
    };
    box.addEventListener('scroll', onScroll, { passive: true });
    return () => box.removeEventListener('scroll', onScroll);
  }, [came, measure]);
  useEffect(() => {
    const box = ref.current;
    if (!box || typeof ResizeObserver !== 'function') return;
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    return () => observer.disconnect();
  }, [measure]);
  return ref;
}

function ToolActivityItemRow({
  item: shownItem,
  disclosureKey,
  defaultOpen,
  contentId,
  scope,
  liveOutput,
}: {
  item: TranscriptItem;
  disclosureKey: string;
  defaultOpen: boolean;
  contentId: string;
  scope: string;
  liveOutput?: LiveShellOutput;
}) {
  const [open, onToggle, chosen, keepOpen] = useRememberedDisclosure(disclosureKey, defaultOpen);
  const fullOutput = useFullToolOutput(scope, shownItem, open);
  const item = fullOutput.item;
  const outcomeUnknown = useToolOutcomeUnknown()(item.id);
  const visualizeTabTitle = visualizeCallTabTitle(scope, item);
  const readStarted = () => startedTask(scope, item);
  const started = useSyncExternalStore(subscribeStartedTasks, readStarted, readStarted);
  const presentation = useMemo(() => {
    const base = desktopToolActivityItemPresentation(item, undefined, { visualizeTabTitle, startedTask: started });
    return outcomeUnknown && base.pending ? outcomeUnknownPresentation(base) : base;
  }, [item, outcomeUnknown, visualizeTabTitle, started]);
  // A settled file change opens in place; its path line also opens the side
  // diff pane on that file (with the way back to the list), where a session
  // has that pane: on that turn's own changes, once the turn has recorded them
  // (while it runs, the inline diff stands alone).
  const turnChanges = useContext(TurnChangesContext);
  const { checkpointId, boundary, visualized } = useToolTurn();
  let diffPath = '';
  if (!presentation.pending) {
    diffPath = presentation.diffPatch ? diffTargetPath(presentation.diffPatch) : presentation.diffDigestPath;
  }
  const openDiff =
    diffPath && checkpointId && turnChanges?.sessionId && turnChanges.onOpenSessionDiff
      ? () => {
          // The diff names its file under the call's folder, not the record's root.
          requestSessionDiffTurn(turnChanges.sessionId, { checkpointId, boundary }, diffPath, {
            cwd: presentation.diffCwd,
            visualized,
          });
          turnChanges.onOpenSessionDiff?.();
        }
      : null;
  const panelOpen = open && presentation.hasDetails;
  const itemRef = useRef<HTMLElement | null>(null);
  const { rendered, appear, onLanded, announce } = useToolActivityDisclosure(panelOpen, itemRef);
  const handleToggle = () => {
    announce();
    onToggle();
  };
  const showMore = () => {
    announce(true);
    keepOpen();
  };
  const copyGate = useMemo(
    () => (fullOutput.copyPending ? { load: fullOutput.load, failed: fullOutput.failed } : null),
    [fullOutput.copyPending, fullOutput.load, fullOutput.failed]
  );
  // Choosing a row lifts its preview only on the way open: a preview closing by hand closes from the height it shows.
  const previewedRef = useRef(!chosen);
  if (panelOpen) previewedRef.current = !chosen;
  const previewing = previewedRef.current;
  const resolvedPreview =
    rendered && presentation.hasDetails ? resolveToolActivityPreviewState(presentation, previewing) : null;
  // Heard only while the row shows it: a closed row does not draw again for each line.
  const { get, subscribe } = (resolvedPreview && !item.liveOutput && liveOutput) || NO_OUTPUT;
  const heardOutput = useSyncExternalStore(subscribe, get, get);
  const liveTail = presentation.pending && presentation.command ? liveTailLines(item.liveOutput || heardOutput, 5) : '';
  const terminalRun = useMemo(() => desktopToolActivityTerminalRuns([item], scope)[0], [item, scope]);
  // What the body shows: a preview lifted or put back, a running command's tail changing (a line more, or one growing
  // until it wraps), its result or its whole output arriving each ease the body to its new height.
  const bodyKey = resolvedPreview
    ? `${resolvedPreview.mode ?? ''}|${resolvedPreview.richOutput}|${presentation.pending}|${liveTail}|${
        presentation.outputText.length
      }`
    : '';

  return (
    <article
      ref={itemRef}
      className={`tool-activity-item ${presentation.tone}`}
      data-open={open ? 'true' : 'false'}
      data-rendered={rendered && presentation.hasDetails ? 'true' : 'false'}
    >
      {terminalRun ? (
        <TerminalRunHeader
          terminalRun={terminalRun}
          sessionId={scope}
          presentation={presentation}
          open={open}
          onToggle={handleToggle}
          contentId={contentId}
          startedAt={toolItemStartedAt(item)}
        />
      ) : (
        renderToolActivityHeader({
          presentation,
          open,
          onToggle: handleToggle,
          contentId,
          startedAt: toolItemStartedAt(item),
        })
      )}
      <ToolCopyGateContext.Provider value={copyGate}>
        {resolvedPreview &&
          renderToolActivityDetails(
            presentation,
            contentId,
            previewing ? showMore : null,
            openDiff,
            <FullToolOutputButton output={fullOutput} />,
            resolvedPreview.mode,
            resolvedPreview.richOutput,
            liveTail,
            { motionKey: bodyKey, collapsed: !panelOpen, appear, onLanded }
          )}
      </ToolCopyGateContext.Provider>
    </article>
  );
}

export function ToolCard({ item, disclosureScope = '' }: { item: TranscriptItem; disclosureScope?: string }) {
  const disclosureKey = toolDisclosureKey(item, disclosureScope);
  const [open, toggleOpen] = useRememberedDisclosure(disclosureKey);
  const contentId = useId();
  const done = toolItemDone(item);
  const startedAt = Number(item.startedAt || 0);
  const callFailedCount = Math.max(0, Number(item.callErrorCount || 0));
  const exitFailedCount = Math.max(0, Number(item.exitErrorCount || 0));
  const denied = isHookApprovalDenialToolItem(item);
  const category = desktopToolActivityCategory(item.name, item.args);
  const rawResult = item.result ?? item.rawResult;
  const count = Math.max(1, Math.round(Number(item.count || 1)));
  const model = useMemo(
    () =>
      deriveToolCardModel(
        {
          name: item.name,
          args: item.args,
          result: item.result,
          rawResult: item.rawResult,
          isError: item.isError,
          errorCount: item.errorCount,
          callErrorCount: item.callErrorCount,
          exitErrorCount: item.exitErrorCount,
          count: item.count,
          completedCount: done ? count : 0,
          startedAt: item.startedAt,
          completedAt: item.completedAt,
          aggregate: Boolean(item.aggregate),
          categories: item.categories,
          doneCategories: item.doneCategories,
          headerFinalized: item.headerFinalized,
          startedTask: item.startedTask,
          // A pending card is derived at zero elapsed ("Running"); the ticking
          // `<Elapsed>` leaf appends the live time, so the card never re-renders
          // per second.
          nowMs: done ? undefined : startedAt || undefined,
        },
        { formatElapsed }
      ) as ToolCardModel,
    [item, done, startedAt, count]
  );
  const hasResult = typeof rawResult === 'string' ? Boolean(rawResult.trim()) : rawResult != null;
  const hasDetails = Boolean(model.detailLine);
  const partialMutation = callFailedCount > 0 && toolItemHasDiff(item);
  const outcomeTone = deriveToolOutcomeTone({
    pending: model.pending,
    groupCount: count,
    callFailedCount,
    exitFailedCount,
    terminalStatus: denied ? 'denied' : model.terminalStatus,
    partialMutation,
  });
  const failure = outcomeTone === 'error';
  const warning = outcomeTone === 'warning';
  const errorCard = (failure || warning) && hasResult;
  const detailRowVisible = Boolean(model.detailLine) && open;
  const localizedFailure = model.headerFailureText ? localizeToolHeaderFailure(model.headerFailure) || t('Failed') : '';
  return (
    <article
      className={`tool-card ${failure ? 'failed' : ''} ${warning ? 'warning' : ''} ${done ? 'settled' : ''}`}
      data-category={category}
      data-kind={errorCard ? 'tool-error-card' : undefined}
      data-open={open ? 'true' : 'false'}
      aria-live={isProvisionalCall(item) ? 'off' : undefined}
    >
      <button
        type="button"
        className="tool-header"
        disabled={!hasDetails}
        onPointerDown={(event) => event.stopPropagation()}
        onClick={toggleOpen}
        aria-expanded={hasDetails ? open : undefined}
        aria-controls={hasDetails ? contentId : undefined}
      >
        <span className="tool-icon">{toolIcon(category)}</span>
        <span
          className="tool-title"
          title={[model.labelText, model.summaryText ? `(${model.summaryText})` : ''].filter(Boolean).join(' ')}
        >
          <b
            data-component={item.aggregate ? 'tool-count-summary' : 'tool-status-title'}
            data-active={!done ? 'true' : 'false'}
          >
            {model.labelText}
          </b>
        </span>
        {model.headerFailureText && (
          <span
            className={`tool-state ${warning ? 'warning' : 'failed'}`}
            role="status"
            title={localizedFailure !== model.headerFailureText ? model.headerFailureText : undefined}
          >
            {localizedFailure}
          </span>
        )}
        {!done && (
          <span className="sr-only" role="status">
            {t('Running')}
          </span>
        )}
        <FoldedFindHint folded={!open} text={() => toolItemsFindText([item])} />
        {hasDetails && (
          <span className="tool-chevron" aria-hidden="true">
            <ChevronRight size={16} />
          </span>
        )}
      </button>
      {detailRowVisible && (
        <div className="tool-detail-line" id={contentId} data-component="tool-collapsed-summary">
          <span className="tool-detail-text" data-placeholder={model.detailIsPlaceholder || undefined}>
            {(splitLineDeltaTokens(model.detailLine) as DetailLinePart[]).map((part, index) =>
              part.delta ? (
                // biome-ignore lint/suspicious/noArrayIndexKey: tokens of one detail line; the position is the identity.
                <em key={index} data-delta={part.delta}>
                  {part.text}
                </em>
              ) : (
                // biome-ignore lint/suspicious/noArrayIndexKey: tokens of one detail line; the position is the identity.
                <React.Fragment key={index}>{part.text}</React.Fragment>
              )
            )}
            {model.detailIsPlaceholder && !done && startedAt > 0 && <Elapsed startedAt={startedAt} prefix=" · " />}
          </span>
        </div>
      )}
      <TranscriptArtifacts items={[item]} />
    </article>
  );
}

const TOOL_CATEGORY_ICONS: Record<string, React.ReactNode> = {
  Patch: <Code2 size={16} />,
  Read: <MxIcon name="open-file" size={16} />,
  Search: <MxIcon name="magnifying-glass" size={16} />,
  'Web Research': <Globe size={16} />,
  Shell: <MxIcon name="terminal" size={16} />,
  Git: <GitBranch size={16} />,
  Agent: <Bot size={16} />,
  Task: <MxIcon name="tasks" size={16} />,
  Memory: <Brain size={16} />,
  MCP: <Plug size={16} />,
  Skill: <ScrollText size={16} />,
  Load: <PackageOpen size={16} />,
  Setup: <Settings2 size={16} />,
  Browser: <AppWindow size={16} />,
  Computer: <Monitor size={16} />,
  Office: <FileSpreadsheet size={16} />,
  Media: <MxIcon name="photo" size={16} />,
  Tidy: <Brush size={16} />,
};

function toolIcon(category: unknown) {
  return TOOL_CATEGORY_ICONS[String(category)] ?? <Layers3 size={16} />;
}
