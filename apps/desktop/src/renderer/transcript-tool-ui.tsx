import { ChevronRight, Globe } from 'lucide-react';
import React, {
  Suspense,
  lazy,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useReducer,
  useContext,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from 'react';
import { callShellOutputs, type LiveShellOutput } from './desktop-snapshot-store';
import type { TranscriptItem } from './desktop-types';
import { firstMatchIn } from './conversation-find-highlight';
import { ConversationFindQueryContext, foldCase, FoldedFindHint, toolItemsFindText } from './conversation-find-hint';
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
import { desktopToolActivityTerminalRuns, toolWorkSummary, type ToolActivityTerminalRun } from './transcript-tool-core';
import { t } from './i18n';
import { registerIdleReclaim } from './idle-reclaim';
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
import { formatElapsed } from './text-format';
import { type LineCounts, lineCountsOf, ToolDiffCounts } from './tool-line-counts';
import { useClock } from './use-clock';
import { CodeDiff } from './transcript-diff';
import { TurnChangesContext, useToolTurn } from './TurnChangesCard';
import { requestSessionDiffTurn } from './session-diff-focus';
import { CopyControl, TextShimmer } from './transcript-primitives';
import { ChangingSlot } from './transcript-changing-slot';
import { StreamingMarkdownFallbackContext } from './StreamingMarkdownBody';
import {
  capPresentation,
  previewOutputLines,
  resolveToolActivityPreviewState,
  toolActivityLooksMarkdown,
  type ToolActivityPreviewMode,
  type ToolActivityPresentation,
} from './transcript-tool-preview';
import { FullToolOutputButton, useFullToolOutput } from './tool-full-output';
import { useToolOutputPrefetch } from './tool-output-prefetch';
import { TranscriptArtifacts } from './transcript-artifacts-ui';
import { announceDisclosureToggle } from './transcript-disclosure-toggle';
import { END_TOLERANCE_PX, scrollMetrics, standsAtEnd } from './transcript-follow-rules';
import { isThought } from './transcript-rows';
import { transcriptRowNamespace } from './transcript-virtual-cache';
import { thoughtReader, type ThoughtPart } from './thought-text';
import {
  forgetChosenWork,
  thoughtSummary,
  useLiveThought,
  type WorkingLine,
} from './working-line';
import { HeightSeat, type HeightSeatProps } from './transcript-height-motion';
import { browserPageRequestsAvailable, requestBrowserPage } from './browser-page-request';
import { useBrowserPageIdentity } from './browser-page-identity';
import { useLoadableFavicon } from './link-kind-icon';
import { useLinkOpenPress } from './link-open-question';
import { linkOpenTarget } from './link-open-target';
import { webLinkOpensEitherWay } from './web-link-open';
import { toolActivityGroupExpands, useToolActivityView } from './tool-activity-expansion';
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
  shortMachineId,
  TOOL_DETAIL_LABELS,
  toolActivityIsCompleted,
  toolItemDone,
  type ToolActivityBrowserPage,
} from './transcript-tool-model';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { splitLineDeltaTokens } from '../../../../packages/protocol-client/src/rows/tool-card-model.mjs';

interface DetailLinePart {
  text: string;
  delta?: '+' | '-';
}

const TOOL_DISCLOSURE_LIMIT = 1_000;
const toolDisclosureStates = new Map<string, boolean>();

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

/** Of a group's key, the part its row's key begins with: another window may key the rows otherwise. */
const groupsOf = (scope: string): string => `:tool-activity:${transcriptRowNamespace(scope)}:`;
const LENT_GROUPS = ':tool-activity::';

export function toolDisclosuresOf(scope: string): [string, boolean][] {
  return [...toolDisclosureStates]
    .filter(([key]) => key.startsWith(`${scope}:`))
    .map(([key, open]) => [key.replace(groupsOf(scope), LENT_GROUPS), open]);
}

export function adoptToolDisclosures(scope: string, entries: readonly (readonly [string, boolean])[]): void {
  for (const [key, open] of entries)
    rememberToolDisclosure(
      key.replace(LENT_GROUPS, () => groupsOf(scope)),
      open
    );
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
  /** Its turn's work is folded: only what its calls made for the person shows. */
  made?: boolean;
  /** What it holds stands open with no header, under its turn's line. */
  bare?: boolean;
}

/** The arrow of a group's or a row's own header. */
const HEADER_ARROW = ':scope > .tool-header > .tool-chevron > svg';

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
  if (previous.running !== next.running) return false;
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

/** How long work that began at `startedAt` has gone on, from 5s; '' for none (0), so the one-second tick stops with it. */
function useElapsed(startedAt: number): string {
  const now = useClock(startedAt > 0);
  const elapsedMs = startedAt ? now - startedAt : 0;
  return elapsedMs >= 5_000 ? formatElapsed(elapsedMs) : '';
}

const workingTime = (elapsed: string): ReactNode =>
  elapsed && (
    <span className="tool-working">
      <span className="tool-working-elapsed">{elapsed}</span>
    </span>
  );

/** What stands after a group's words: how long it has run while a call of it does, the lines its edits changed once the
 *  turn is at work in it no more (`counts`). */
function ToolGroupTail({ startedAt, counts }: { startedAt: number; counts: LineCounts | null }) {
  const elapsed = useElapsed(startedAt);
  return (
    <ChangingSlot of={elapsed ? 'time' : counts ? 'end' : ''}>
      <ToolDiffCounts counts={counts} total />
      {workingTime(elapsed)}
    </ChangingSlot>
  );
}

/** What stands after a row's words: how long the call has run, then how it ended. */
function ToolRowTail({ startedAt, children }: { startedAt: number; children: ReactNode }) {
  const elapsed = useElapsed(startedAt);
  return (
    <ChangingSlot of={elapsed ? 'time' : startedAt ? '' : 'end'}>
      {children}
      {workingTime(elapsed)}
    </ChangingSlot>
  );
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
  const [chosenOpen, toggleOpen] = useRememberedDisclosure(disclosureKey, toolActivityGroupExpands(calls, mode));
  const groupRef = useRef<HTMLElement | null>(null);
  const workRef = useRef<HTMLDivElement | null>(null);
  // A group the reader opened while the turn was at work in it stands open over its header until they fold it.
  const [workOpen, toggleWork] = useRememberedDisclosure(disclosureKey && `${disclosureKey}:work`);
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
  // Of the two bodies the header opens, the one that changes its state turns its arrow.
  const stoodOpen = useRef(open || workOpen);
  const arrow = () =>
    stoodOpen.current === (open || workOpen)
      ? null
      : (groupRef.current?.querySelector<SVGElement>(HEADER_ARROW) ?? null);
  useLayoutEffect(() => {
    stoodOpen.current = open || workOpen;
  });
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
        ? toolWorkSummary(items, { startedKindOf: (item) => startedTask(disclosureScope, item)?.kind })
        : thoughtSummary(steps),
    [items, steps, disclosureScope, startedKinds]
  );
  const lineSaid = useRef<HTMLSpanElement | null>(null);
  const lineSaidId = useId();
  const lineState = useLineState(line);
  const over = !pending && !running && line === undefined;
  const lineCounts = useMemo(() => (over ? lineCountsOf(calls) : null), [over, calls]);
  const browserPage = useMemo(() => desktopToolActivityBrowserPage(items), [items]);
  const openedPage = useMemo(() => browserOpenedPage(items), [items]);
  // An older group on a phone holds cut outputs: read them while the reader
  // rests nearby, so opening a call shows its whole output at once.
  useToolOutputPrefetch(groupRef, disclosureScope, calls);
  const lastKey = lastShown ? activityItemKey(lastShown, shown.length - 1) : '';
  const at = !bare && (running || line !== undefined) && isThought(lastShown) ? lastKey : '';
  const listKey = `${lastKey}\0${at}`;
  const details = (shuts: boolean) => (
    <ToolActivityDetails
      items={shown}
      disclosureKey={disclosureKey}
      whole={mode === 'whole'}
      scope={disclosureScope}
      liveOutput={liveOutput}
      at={at}
      bare={bare}
      shuts={shuts}
    />
  );
  // History can prepend calls without changing the row key: what those did joins the words at once.
  const title = line ? (
    line(lineSaid)
  ) : (
    <React.Fragment key={calls[0] && activityItemKey(calls[0], 0)}>
      <span className="tool-title tool-activity-title" title={summary}>
        <b>{summary}</b>
      </span>
      {pending && (
        <span className="sr-only" role="status">
          {t('Running')}
        </span>
      )}
      <ToolGroupTail startedAt={startedAt} counts={lineCounts} />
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
          motionKey={listKey}
          collapsed={!workOpen}
          appear={work.appear}
          arrow={arrow}
          onLanded={work.onLanded}
        >
          <div className="tool-activity-work-steps" id={workId} ref={workRef}>
            {details(!workOpen)}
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
          motionKey={listKey}
          collapsed={!open}
          appear={appear}
          arrow={arrow}
          lastPart=".tool-activity-details > .tool-activity-item:last-child"
          onLanded={onLanded}
        >
          <div className="tool-activity-content" id={contentId}>
            {details(!open)}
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
  whole,
  scope,
  liveOutput,
  at,
  bare,
  shuts,
}: {
  items: readonly TranscriptItem[];
  disclosureKey: string;
  /** Each of them starts open. */
  whole: boolean;
  scope: string;
  liveOutput?: LiveShellOutput;
  /** The key of the thought the turn is at here, over its working line; '' for none. */
  at: string;
  /** No header stands over the list. */
  bare: boolean;
  /** The list is easing shut. */
  shuts: boolean;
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
        const row = {
          item,
          disclosureKey: disclosureChildKey(disclosureKey, key),
          defaultOpen: whole,
          contentId: `${contentId}-item-${index}`,
          scope,
        };
        return isThought(item) ? (
          <ThoughtItem key={key} {...row} at={key === at} alone={!bare && items.length === 1} shuts={shuts} />
        ) : (
          <ToolActivityItem key={key} {...row} liveOutput={outputOf?.get(key)} />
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

/** A `terminal` run's row: the verb shines while the command runs, "Done"
 *  once it ended, and the row ends with the state's dot and "View", which
 *  opens the dock on the run's tab. */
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

/** The header of a row: a plain container, whose disclosure is a stretched sibling button and whose file link a button of
 *  its own, so controls never nest. Clicks on its text reach the container and toggle. */
function ToolRowHeader({
  title,
  label,
  opens = true,
  open,
  onToggle,
  contentId,
  children,
  end,
}: {
  title: string;
  /** The disclosure's name. */
  label: string;
  opens?: boolean;
  open: boolean;
  onToggle: () => void;
  contentId: string;
  children: ReactNode;
  /** What ends the row, after its arrow. */
  end?: ReactNode;
}) {
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the stretched sibling button is the keyboard path; this click only widens the target.
    // biome-ignore lint/a11y/useKeyWithClickEvents: same as above.
    <div
      className="tool-header tool-activity-item-header"
      title={title}
      data-disclosure={opens ? 'true' : 'false'}
      onPointerDown={(event) => event.stopPropagation()}
      onClick={opens ? onToggle : undefined}
    >
      {opens && (
        <button
          type="button"
          className="tool-activity-item-toggle"
          aria-label={label}
          aria-expanded={open}
          aria-controls={contentId}
          onClick={(event) => {
            event.stopPropagation();
            onToggle();
          }}
        />
      )}
      {children}
      {opens && (
        <span className="tool-chevron" aria-hidden="true">
          <ChevronRight size={16} />
        </span>
      )}
      {end}
    </div>
  );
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
  const metaLine = presentation.hasDetails ? toolActivityMetaLine(presentation) : '';
  let outcome: ReactNode;
  if (run?.state === 'finished') outcome = <span className="tool-activity-item-result">{t('Done')}</span>;
  else if (run?.state !== 'running') {
    outcome = (
      <ToolRowOutcome
        presentation={presentation}
        metaBesideVerb={!presentation.hasDetails || !presentation.headerSubject}
      />
    );
  }
  return (
    <ToolRowHeader
      title={[presentation.title, presentation.subject, presentation.resultLabel, metaLine].filter(Boolean).join(' · ')}
      label={[presentation.verb, presentation.headerSubject].filter(Boolean).join(' ')}
      opens={presentation.hasDetails}
      open={open}
      onToggle={onToggle}
      contentId={contentId}
      end={run?.end}
    >
      <span className="tool-title tool-activity-item-title">
        <b>{run?.state === 'running' ? <TextShimmer text={presentation.verb} /> : presentation.verb}</b>
        {presentation.headerSubject && (
          <small>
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
      <ToolRowTail startedAt={presentation.pending || run?.state === 'running' ? startedAt : 0}>
        <ToolDiffCounts counts={presentation.diffCounts} />
        {outcome}
      </ToolRowTail>
      {presentation.pending && (
        <span className="sr-only" role="status">
          {t('Running')}
        </span>
      )}
    </ToolRowHeader>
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
 *  path opens the side diff pane where there is one), then the diff, edge to
 *  edge, scrolling under the fixed path line. */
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
  seat: Pick<HeightSeatProps, 'motionKey' | 'collapsed' | 'appear' | 'arrow' | 'onLanded'>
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

/** Whether the reader has text selected in `steps`, or is back in words that keep their end in view. */
function readsIn(steps: HTMLElement | null): boolean {
  if (!steps) return false;
  const selection = document.getSelection();
  if (selection && !selection.isCollapsed && selection.containsNode(steps, true)) return true;
  return steps.querySelector('.thought-words[data-left]') !== null;
}

/** Whether the reader is at something in `steps`: text selected, the focus, words they scrolled back in, or a transcript
 *  scrolled up to them. */
function inUse(steps: HTMLElement | null): boolean {
  if (!steps?.isConnected) return false;
  if (readsIn(steps) || steps.contains(document.activeElement)) return true;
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

/** One of the model's thoughts among its calls: a row that says how long it took and opens its words. The one the turn is
 *  `at` shows them as they come with no row over them, and so does one `alone` under a header that says the same. */
const ThoughtItem = React.memo(function ThoughtItem({
  item,
  disclosureKey,
  defaultOpen,
  contentId,
  scope,
  at,
  alone,
  shuts,
}: {
  item: TranscriptItem;
  disclosureKey: string;
  defaultOpen: boolean;
  contentId: string;
  scope: string;
  at: boolean;
  alone: boolean;
  shuts: boolean;
}) {
  const itemRef = useRef<HTMLElement | null>(null);
  const heard = useLiveThought(scope, item, wholeThought) ?? item;
  const live = heard.streaming === true;
  const [chosenOpen, toggle, , keepOpen] = useRememberedDisclosure(disclosureKey, defaultOpen);
  const query = useContext(ConversationFindQueryContext);
  /** The query the reader shut it under, until the find is closed. */
  const [shutFor, setShutFor] = useState('');
  if (query === '' && shutFor !== '') setShutFor('');
  const found = query !== '' && query !== shutFor && toolItemsFindText([heard]).includes(foldCase(query));
  const was = useRef({ at, found });
  // Words the reader is at as the turn goes on from them, or that the find had open as it is closed, stay open.
  const keeps =
    !chosenOpen && ((was.current.at && !at && inUse(itemRef.current)) || (was.current.found && !found && query === ''));
  const open = at || alone || chosenOpen || found || keeps;
  useLayoutEffect(() => {
    was.current = { at, found };
    if (keeps) keepOpen();
  });
  const { rendered, appear, onLanded, announce } = useToolActivityDisclosure(open, itemRef);
  // What the turn was at keeps its few lines while the reader is at them, and until it or its list has shut: whole, it would
  // show another end of the words on its way.
  const short = useRef(at);
  if (at) short.current = true;
  else if (short.current && (!rendered || (open && !shuts && !readsIn(itemRef.current)))) short.current = false;
  const held = short.current && !at;
  const [, look] = useReducer((count: number) => count + 1, 0);
  useEffect(() => {
    if (!held) return;
    const onSelection = () => {
      if (!readsIn(itemRef.current)) look();
    };
    document.addEventListener('selectionchange', onSelection);
    return () => document.removeEventListener('selectionchange', onSelection);
  }, [held]);
  const press = () => {
    announce();
    setShutFor(open ? query : '');
    if (open === chosenOpen) toggle();
  };
  const whole = useFullToolOutput(scope, heard, open && !live);
  const text = String((typeof whole.item.result === 'string' ? whole.item.result : heard.text) ?? '');
  const [read] = useState(thoughtReader);
  const parts = useMemo(() => (rendered ? read(text, live) : []), [rendered, read, text, live]);
  if (!text.trim()) return null;
  const label = thoughtSummary([heard]);
  return (
    <article
      ref={itemRef}
      className={`tool-activity-item neutral${short.current ? ' thought-live' : ''}`}
      data-open={open ? 'true' : 'false'}
      data-rendered={rendered ? 'true' : 'false'}
    >
      {!at && !alone && (
        <ToolRowHeader title={label} label={label} open={open} onToggle={press} contentId={contentId}>
          <span className="tool-title tool-activity-item-title">
            <b>{label}</b>
          </span>
        </ToolRowHeader>
      )}
      {rendered && (
        <HeightSeat
          className="tool-activity-item-body"
          contentClassName="tool-activity-item-body-inner"
          id={contentId}
          motionKey={`${short.current}|${live}|${text.length}`}
          collapsed={!open}
          appear={appear}
          arrow={() => itemRef.current?.querySelector<SVGElement>(HEADER_ARROW) ?? null}
          onLanded={onLanded}
        >
          {parts.map((part, index) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: a thought only grows at its end; a part's place is its identity.
            <section key={index} className="thought-part">
              {part.title && <p className="thought-title">{part.title}</p>}
              {part.paragraphs.length > 0 && <ThoughtWords part={part} short={short.current} onEnd={look} />}
            </section>
          ))}
          {!live && <FullToolOutputButton output={whole} />}
        </HeightSeat>
      )}
    </article>
  );
});

const wholeThought = (item: TranscriptItem): TranscriptItem => item;

/** The words under a thought's heading: all of them, or eight lines (`short`) with the end in view and the words before it
 *  a scroll away. */
const ThoughtWords = React.memo(function ThoughtWords({
  part,
  short,
  onEnd,
}: {
  part: ThoughtPart;
  short: boolean;
  /** The reader who had scrolled back in the lines is at their end again. */
  onEnd: () => void;
}) {
  const ref = useClampedWords(short, part, onEnd);
  return (
    <div ref={ref} className="tool-activity-item-prompt thought-words">
      {part.paragraphs.map((paragraph, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: a thought only grows at its end; a paragraph's place is its identity.
        <ThoughtParagraph key={index} text={paragraph} />
      ))}
    </div>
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

/** Marks a box of words that is cut short (`data-cut`: the sides that are). It keeps their end in view until the reader
 *  scrolls back in it (`data-left`), and again once they are at the end (`onEnd`). The open find takes the box to its first
 *  match, once: from there it is the reader's. Marked in the page itself, before it is painted. */
function useClampedWords(short: boolean, part: ThoughtPart, onEnd: () => void) {
  const ref = useRef<HTMLDivElement | null>(null);
  const atEnd = useRef(true);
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
    box.toggleAttribute('data-left', cut && !atEnd.current);
  }, [short]);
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
    if (!box || !short) return;
    const onScroll = () => {
      // Put there by the find, not by the reader.
      if (box.scrollTop === top.current) return;
      const left = !atEnd.current;
      if (box.scrollHeight - box.clientHeight - box.scrollTop <= END_TOLERANCE_PX) atEnd.current = true;
      else if (box.scrollTop < top.current) atEnd.current = false;
      top.current = box.scrollTop;
      measure();
      if (left && atEnd.current) onEnd();
    };
    box.addEventListener('scroll', onScroll, { passive: true });
    return () => box.removeEventListener('scroll', onScroll);
  }, [short, measure, onEnd]);
  useEffect(() => {
    const box = ref.current;
    if (!box || !short || typeof ResizeObserver !== 'function') return;
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    return () => observer.disconnect();
  }, [short, measure]);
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
            {
              motionKey: bodyKey,
              collapsed: !panelOpen,
              appear,
              arrow: () => itemRef.current?.querySelector<SVGElement>(HEADER_ARROW) ?? null,
              onLanded,
            }
          )}
      </ToolCopyGateContext.Provider>
    </article>
  );
}
