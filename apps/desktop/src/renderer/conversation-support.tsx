import {
  Fragment,
  useCallback,
  useMemo,
  type Dispatch,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  type SetStateAction,
} from 'react';
import { ArrowDown } from 'lucide-react';
import type {
  DesktopAbortOptions,
  DesktopPromptContent,
  DesktopSubmitOptions,
  SessionSnapshot,
} from '../shared/contract';
import { t } from './i18n';
import { describeError, ErrorMarker, ErrorNotice, errorWithKind, WordedError } from './ErrorNotice';
import { mediaRefusalText } from './localized-error';
import { localizeSessionNotice } from './session-notice';
import { requestOpenModelPicker } from './model-picker-event';
import { quotaResetLabel } from './quota-continue';
import { resumeFailedTurn } from './use-conversation-retry';
import type { CommandSurface as CommandSurfaceName, SettingsSection } from './slash-commands';
import type { ConversationView, LiveShellOutput } from './desktop-snapshot-store';
import type { TranscriptItem } from './desktop-types';
import { ImageRefusalActions } from './ImageRefusalActions';
import { imageRefusalOf } from './image-refusal';
import { TranscriptAssistantRow, type TranscriptAssistantRowProps } from './TranscriptAssistantRow';
import {
  groupSteps,
  submissionIdentity,
  type ToolActivityRow,
  type TurnWorkRow,
  transcriptRowArchived,
  turnPromptText,
  type TranscriptRowModel,
} from './transcript-rows';
import { showsResponseFooter, TranscriptResponseFooter, TranscriptRow } from './transcript-row';
import { completionActivityKey, LiveActivity } from './transcript-status';
import { dropTranscriptScrollDeviation } from './transcript-follow-rules';
import { ToolActivityGroup } from './transcript-tool-ui';
import { TurnWorkLine } from './turn-work-line';
import type { WorkingLine } from './working-line';
import { HeightSeat } from './transcript-height-motion';
import { BAND_REST, fitBandRest } from './transcript-list-geometry';
import { declareDrawnFromProps } from './transcript-list-row-equality';
import {
  AskUserRecord,
  askUserCardKey,
  isSettledQuestionCard,
  questionCardCallId,
  splitAskUser,
  toolCallsOf,
} from './ask-user-record';
import { PreviewedTurnChangesCard, type TurnPreviewContext } from './transcript-visualize-card';
import { ToolTurnProvider, TurnChangesFooterPill } from './TurnChangesCard';
import { turnRecordOf, type TurnChangesRef } from './turn-changes-model';
import { desktopPromptDisplayText, pendingPromptImages, type PendingPromptItem } from './conversation-prompt-items';
import { nextComposerSubmissionId, submissionHasComposer, trackSendingPrompt } from './composer-draft';

declareDrawnFromProps(ToolTurnProvider, TranscriptAssistantRow);

/** The pane-local actions the composer is handed. They are wired once and
 *  address the pane's own route through refs, so a prop change never
 *  re-creates a handler the composer holds. */
export type ConversationComposerActions = {
  submit: (content: DesktopPromptContent, options?: DesktopSubmitOptions) => Promise<unknown>;
  invokeResult: <T>(action: () => T | Promise<T>) => Promise<T | undefined>;
  applySnapshot: (snapshot: SessionSnapshot | null) => void;
  onNewTask: () => void;
  onResumeSession: (id: string) => void;
  onOpenSessions: () => void;
  onOpenProjects: () => void;
  onOpenSettings: (section?: SettingsSection | null) => void;
  onOpenCommandSurface: (surface: CommandSurfaceName) => void;
  onClearToNewTask?: (sessionId: string) => void;
  onInherit: () => Promise<boolean>;
};

export type ToolActivityPart =
  | { tools: TranscriptItem[]; asked?: undefined }
  | { tools?: undefined; asked: TranscriptItem }
  | { tools?: undefined; asked?: undefined; waiting: true };

/** A roll-up cut after each question among its members, so the calls made
 *  after a question are a roll-up of their own; any other item as it is. */
function questionChunks(item: TranscriptItem, taken: (member: TranscriptItem) => boolean): TranscriptItem[] {
  const members = toolCallsOf(item);
  const chunks: TranscriptItem[][] = [[]];
  for (const member of members) {
    chunks.at(-1)?.push(member);
    if (taken(member)) chunks.push([]);
  }
  if (!chunks.at(-1)?.length) chunks.pop();
  if (chunks.length < 2) return [item];
  return chunks.map((chunk, at) => ({
    ...item,
    ...(at > 0 ? { id: `${String(item.id)}:${at}` } : {}),
    toolMembers: chunk,
    count: chunk.length,
    completedCount: chunk.reduce((done, member) => done + Number(member.completedCount ?? 0), 0),
  }));
}

/** A tool group's calls in call order, cut at each question it holds (also
 *  inside a roll-up): an answered one is its record, a waiting one the live
 *  card. */
export function toolActivityParts(
  items: readonly TranscriptItem[],
  hasCard: boolean,
  cardKey?: string
): ToolActivityPart[] {
  const parts: ToolActivityPart[] = [];
  let tools: TranscriptItem[] = [];
  const cut = () => {
    if (tools.length) parts.push({ tools });
    tools = [];
  };
  const taken = (member: TranscriptItem) => {
    const { asked, waiting } = splitAskUser([member], hasCard, cardKey);
    return asked.length > 0 || waiting;
  };
  for (const item of items.flatMap((entry) => questionChunks(entry, taken))) {
    const { rest, asked, waiting } = splitAskUser([item], hasCard, cardKey);
    tools.push(...rest);
    if (!asked.length && !waiting) continue;
    cut();
    for (const question of asked) parts.push({ asked: question });
    if (waiting) parts.push({ waiting: true });
  }
  cut();
  return parts;
}

/** Chromium defers a press that lands INSIDE the live selection: it waits for
 *  a drag it is no longer allowed to start, so the next drag-select is
 *  swallowed. Collapsing the selection first makes every press begin a fresh
 *  range; shift-extend, the right-click menu and text fields keep theirs. */
export function collapseSelectionOnPress(event: ReactMouseEvent<HTMLElement>) {
  if (event.button !== 0 || event.shiftKey) return;
  const target = event.target as HTMLElement | null;
  if (target?.closest?.('input, textarea, [contenteditable="true"]')) return;
  const selection = window.getSelection();
  if (selection && !selection.isCollapsed) selection.removeAllRanges();
}

export function JumpToLatestButton({ visible, onJump }: { visible: boolean; onJump: () => void }) {
  return (
    <button
      type="button"
      className="jump-to-latest"
      aria-hidden={visible ? undefined : true}
      tabIndex={visible ? undefined : -1}
      onPointerDown={(event) => {
        if (!event.isPrimary || event.button !== 0) return;
        // A live wheel/fling can cancel the later click. Take the tail on the
        // press itself so the jump also stops the remaining scroll frames.
        event.preventDefault();
        onJump();
      }}
      // Native keyboard activation has no pointerdown and reports detail 0.
      onClick={(event) => {
        if (event.detail === 0) onJump();
      }}
      aria-label={t('Jump to latest message')}
    >
      <ArrowDown size={16} />
    </button>
  );
}

function optimisticPromptFor(
  content: DesktopPromptContent,
  options: DesktopSubmitOptions | undefined,
  { id, queuedBehindTurn }: { id: string; queuedBehindTurn: boolean }
): PendingPromptItem {
  const submittedAt = Number(options?.submittedAt);
  const trackedSubmittedAt = Number.isFinite(submittedAt) && submittedAt > 0 ? submittedAt : Date.now();
  const images = pendingPromptImages(options);
  return {
    id,
    kind: 'user',
    text: desktopPromptDisplayText(content, options),
    typed: true,
    pending: true,
    accepted: false,
    submittedAt: trackedSubmittedAt,
    at: trackedSubmittedAt,
    queuedBehindTurn,
    ...(queuedBehindTurn && options?.priority === 'later' ? { steer: 'held' as const } : {}),
    ...(images.length ? { images } : {}),
  };
}

export type AcceptSnapshotContext = {
  snapshotRevision?: string | number | null;
  restoring?: boolean;
  snapshotPreview?: boolean;
};

export function settlePrompt(
  current: PendingPromptItem[],
  prompt: PendingPromptItem,
  accepted: unknown,
  context?: AcceptSnapshotContext
): PendingPromptItem[] {
  if (!current.includes(prompt)) return current;
  if (accepted !== true) return current.filter((item) => item !== prompt);
  const confirmed = {
    ...prompt,
    accepted: true,
    ...(context?.snapshotRevision !== undefined ? { acceptedSnapshotRevision: context.snapshotRevision } : {}),
    ...(context?.restoring || context?.snapshotPreview ? { acceptedWhileRestoring: true } : {}),
  };
  return current.map((item) => (item === prompt ? confirmed : item));
}

export function useConversationComposerActions({
  acceptSnapshotContextRef,
  armFollowOnSubmitRef,
  composerActions,
  draftModeRef,
  goalSubmission,
  goalSubmitScopeRef,
  queuedBehindTurnAtSubmit,
  routeSessionIdRef,
  setOptimisticPrompts,
  suppressDraftSubmitPaintHandoff,
}: {
  acceptSnapshotContextRef?: { current: AcceptSnapshotContext };
  armFollowOnSubmitRef: { current: () => void };
  composerActions: { current: ConversationComposerActions };
  draftModeRef: { current: boolean };
  goalSubmission: { current: { id: string; scope: string } | null };
  goalSubmitScopeRef: { current: string };
  queuedBehindTurnAtSubmit: { current: boolean };
  routeSessionIdRef: { current: string };
  setOptimisticPrompts: Dispatch<SetStateAction<PendingPromptItem[]>>;
  suppressDraftSubmitPaintHandoff: { current: boolean };
}) {
  // Every handler below is wired once and reads the latest props through the
  // stable refs passed in, so none of them lists a ref's `.current` as a dependency.
  // biome-ignore lint/correctness/useExhaustiveDependencies: stable refs and state setters, read at call time.
  const composerSubmit = useCallback(async (content: DesktopPromptContent, options?: DesktopSubmitOptions) => {
    const submissionId = String(options?.id || '').trim() || nextComposerSubmissionId();
    const queuedBehindTurn = queuedBehindTurnAtSubmit.current;
    const retry = { content, options: { ...options, id: submissionId } };
    const optimistic: PendingPromptItem = {
      ...optimisticPromptFor(content, options, { id: submissionId, queuedBehindTurn }),
      // "Send again" on a bubble: the bubble alone holds the message.
      ...(options?.retryFailedTurn || submissionHasComposer(submissionId) ? {} : { retry }),
    };
    const trackedSubmittedAt = optimistic.submittedAt;
    const materializingDraft = draftModeRef.current;
    if (materializingDraft) suppressDraftSubmitPaintHandoff.current = true;
    // Every idle submit closes completed goal chrome, even without a diff.
    // The goal lane decides whether its goal is complete; queued follow-ups
    // ride the active turn and must not touch the current chrome.
    if (!queuedBehindTurnAtSubmit.current) {
      goalSubmission.current = { id: submissionId, scope: goalSubmitScopeRef.current };
    }
    setOptimisticPrompts((current) => [...current.filter((item) => item.id !== submissionId), optimistic]);
    armFollowOnSubmitRef.current();
    window.mixdogDesktop?.perfLog?.(`prompt-submit phase=renderer-queued id=${submissionId}`);
    const acceptedStartedAt = performance.now();
    // The bubble owns the failed message (and its retry); the composer treats
    // it as sent.
    const keepFailedSteer = () => {
      setOptimisticPrompts((current) =>
        current.map((item) => (String(item.id) === submissionId ? { ...item, steer: 'failed' as const, retry } : item))
      );
      return true;
    };
    const rollbackPendingFlags = () => {
      if (materializingDraft) suppressDraftSubmitPaintHandoff.current = false;
      if (goalSubmission.current?.id === submissionId) goalSubmission.current = null;
    };
    let accepted: unknown;
    try {
      const sentOptions = { ...retry.options, submittedAt: trackedSubmittedAt };
      const send = () => composerActions.current.submit(content, sentOptions);
      // An idle refusal belongs to the composer that restores the draft; the
      // global invocation handler would announce it and turn it into a second refusal.
      const result =
        optimistic.queuedBehindTurn || options?.retryFailedTurn ? composerActions.current.invokeResult(send) : send();
      if (!materializingDraft) trackSendingPrompt({ prompt: optimistic, content, options: sentOptions }, result);
      accepted = await result;
    } catch (error) {
      rollbackPendingFlags();
      if (optimistic.queuedBehindTurn) return keepFailedSteer();
      setOptimisticPrompts((current) => settlePrompt(current, optimistic, false));
      throw error;
    }
    // A message sent behind a running turn already stands in the transcript:
    // a failed send stays there as "Not sent · Send again" (with the composer
    // cleared) instead of moving back into the editor.
    if (accepted !== true && optimistic.queuedBehindTurn) return keepFailedSteer();
    if (accepted !== true) rollbackPendingFlags();
    const acceptContext = acceptSnapshotContextRef?.current;
    setOptimisticPrompts((current) => settlePrompt(current, optimistic, accepted, acceptContext));
    window.mixdogDesktop?.perfLog?.(
      `prompt-submit phase=renderer-host-ack id=${submissionId}` +
        ` accepted=${accepted === true ? 1 : 0}` +
        ` wait=${(performance.now() - acceptedStartedAt).toFixed(0)}ms`
    );
    return accepted;
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: stable refs and state setter, read at call time.
  const forwarded = useMemo(
    () => ({
      composerAbort: (options: DesktopAbortOptions = {}) =>
        composerActions.current.invokeResult(() => {
          const host = window.mixdogDesktop;
          const sessionId = routeSessionIdRef.current;
          return sessionId ? host.abortSession(sessionId, options) : { aborted: false };
        }),
      composerInvokeResult: <T,>(action: () => T | Promise<T>) => composerActions.current.invokeResult(action),
      composerResumeTurn: (turnKey: string) => {
        const sessionId = routeSessionIdRef.current;
        armFollowOnSubmitRef.current();
        return composerActions.current.invokeResult(() => resumeFailedTurn(sessionId, turnKey));
      },
      composerQueuedRestored: (ids: string[]) => {
        if (ids.length === 0) return;
        const restored = new Set(ids);
        setOptimisticPrompts((current) => {
          const next = current.filter((item) => !restored.has(String(item.id)));
          return next.length === current.length ? current : next;
        });
      },
      composerApplySnapshot: (next: SessionSnapshot | null) => composerActions.current.applySnapshot(next),
      composerOnNewTask: () => composerActions.current.onNewTask(),
      composerOnClearToNewTask: () => {
        const sessionId = routeSessionIdRef.current;
        if (sessionId) composerActions.current.onClearToNewTask?.(sessionId);
      },
      composerOnResumeSession: (id: string) => composerActions.current.onResumeSession(id),
      composerOnOpenSessions: () => composerActions.current.onOpenSessions(),
      composerOnOpenProjects: () => composerActions.current.onOpenProjects(),
      composerOnOpenSettings: (section?: SettingsSection | null) => composerActions.current.onOpenSettings(section),
      composerOnOpenCommandSurface: (surface: CommandSurfaceName) =>
        composerActions.current.onOpenCommandSurface(surface),
      composerOnInherit: () => composerActions.current.onInherit(),
    }),
    []
  );
  return { ...forwarded, composerSubmit };
}

/** Which surface a key belongs to: the transcript takes the paging keys, and
 *  every printable keystroke lands in the composer wherever focus sits. */
export function conversationKeyDownCapture(
  event: ReactKeyboardEvent<HTMLElement>,
  {
    readOnly,
    viewport,
    onTranscriptKey,
  }: {
    readOnly: boolean;
    viewport: { current: HTMLDivElement | null };
    onTranscriptKey(input: { key: string }): void;
  }
): void {
  if (readOnly) return;
  const target = event.target as HTMLElement | null;
  if (ownsTranscriptKey(event, target)) {
    const element = viewport.current;
    if (element) {
      event.preventDefault();
      onTranscriptKey({ key: event.key });
      scrollTranscriptForKey(element, event.key);
    }
    return;
  }
  focusComposerForTyping(event, target);
}

const EDITABLE_SELECTOR = 'textarea, input, select, [contenteditable="true"]';

function ownsTranscriptKey(event: ReactKeyboardEvent<HTMLElement>, target: HTMLElement | null): boolean {
  const homeOrEnd = event.key === 'Home' || event.key === 'End';
  if (!homeOrEnd && event.key !== 'PageUp' && event.key !== 'PageDown') return false;
  if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return false;
  if (homeOrEnd && target?.closest(EDITABLE_SELECTOR)) return false;
  if (event.currentTarget.querySelector('[data-composer-palette-open="true"], [role="listbox"]')) return false;
  return !target?.closest('[data-scrollable]');
}

function scrollTranscriptForKey(element: HTMLDivElement, key: string): void {
  if (key === 'PageUp' || key === 'PageDown') {
    const direction = key === 'PageDown' ? 1 : -1;
    // A page is what shows above the dock: the scroller runs on under it (its shell clips that part).
    const shown = Math.min(element.clientHeight, element.parentElement?.clientHeight ?? element.clientHeight);
    element.scrollBy({ top: Math.round(shown * 0.9) * direction, behavior: 'auto' });
    return;
  }
  // An absolute target is logical: a row offset the timeline still
  // holds from a touch scroll ends with this write.
  dropTranscriptScrollDeviation(element);
  element.scrollTo({ top: key === 'Home' ? 0 : element.scrollHeight, behavior: 'auto' });
}

/** A printable key, or the IME "Process" key that starts a composition, pressed outside a field refocuses the composer before the character commits. */
function focusComposerForTyping(event: ReactKeyboardEvent<HTMLElement>, target: HTMLElement | null): void {
  if (event.ctrlKey || event.metaKey || event.altKey) return;
  if (event.key.length !== 1 && event.key !== 'Process') return;
  if (!target || typeof target.closest !== 'function') return;
  if (target.closest(EDITABLE_SELECTOR)) return;
  // Space presses the focused button (the send disc, a menu row); it is not typing.
  if (event.key === ' ' && target.closest('button')) return;
  // Structural hook, not the accessible name: the aria-label is
  // localized, so matching its English copy never found the
  // textarea outside the English UI.
  event.currentTarget
    .querySelector<HTMLTextAreaElement>('.composer-input-row textarea')
    ?.focus({ preventScroll: true });
}

/** A turn's visualize cards and whether a row already seated them. */
export type TurnCardsSeat = {
  cards: ReactNode;
  placed: boolean;
  /** The files the turn showed as visualize cards: its changes card lists none of them. */
  visualized?: readonly string[];
  /** Unified turn-end reveal decision shared with `ToolVisualizeCards`. */
  revealed?: boolean;
  /** The row holds its turn's cards (its changes card or visualize opens), shown or still held. */
  carries?: boolean;
  /** Synchronous preview-exclusion context shared with `ToolVisualizeCards`. */
  previewContext?: TurnPreviewContext;
};

/** A prompt or turn end after `item`: a later turn has begun since it failed. */
function laterTurnFollows(items: readonly TranscriptItem[], item: TranscriptItem | undefined): boolean {
  const index = item ? items.indexOf(item) : -1;
  if (index < 0) return false;
  for (let next = index + 1; next < items.length; next += 1) {
    const kind = items[next]?.kind;
    if (kind === 'user' || kind === 'turndone') return true;
  }
  return false;
}

/** The quota stamp a stopped turn carries for the composer's stop card. */
function stopQuota(item: TranscriptItem | undefined): { provider?: unknown; resetAt?: unknown } | undefined {
  const quota = item?.quota;
  return quota && typeof quota === 'object' ? (quota as { provider?: unknown; resetAt?: unknown }) : undefined;
}

/** The composer's stop card title for a stop it owns; null for any other failure. */
function composerStopLabel(kind: string): string | null {
  if (kind === 'quota') return t('Usage limit reached');
  if (kind === 'entitlement') return t('Not included in your plan');
  if (kind === 'billing') return t('Out of credits or at spend limit');
  return null;
}

/** The fallback routes a failed turn skipped (`skippedFallbacks` on its end), as
 *  one line naming them and, for the tooltip, why each was passed over. */
function skippedFallbacksLine(item: unknown): { line: string; title: string } | null {
  const skipped = (item as { skippedFallbacks?: unknown } | undefined)?.skippedFallbacks;
  if (!Array.isArray(skipped) || !skipped.length) return null;
  const routes = skipped.map((entry) => {
    const route = (entry ?? {}) as Record<string, unknown>;
    const name = String(route.providerName || route.provider || '');
    const model = String(route.model || '');
    return {
      label: [name, model].filter(Boolean).join(' · ') || String(route.route || ''),
      reason: String(route.reason || ''),
    };
  });
  return {
    line: t('Skipped fallback: {{routes}}', { routes: routes.map((route) => route.label).join(', ') }),
    title: routes.map((route) => (route.reason ? `${route.label} — ${route.reason}` : route.label)).join('\n'),
  };
}

function errorRemedy(
  failureKind: string | undefined,
  {
    readOnly,
    imageRefusal,
    sessionId,
    onOpenSettings,
  }: {
    readOnly: boolean;
    imageRefusal: ReturnType<typeof imageRefusalOf>;
    sessionId: string;
    onOpenSettings(section?: SettingsSection | null): void;
  }
): ReactNode {
  if (readOnly) return undefined;
  if (imageRefusal) return <ImageRefusalActions refusal={imageRefusal} sessionId={sessionId} />;
  if (failureKind === 'reauth' || failureKind === 'authentication') {
    return (
      <button type="button" onClick={() => onOpenSettings('providers')}>
        {t('Sign in again')}
      </button>
    );
  }
  if (failureKind === 'overloaded') {
    return (
      <button type="button" onClick={() => requestOpenModelPicker()}>
        {t('Switch model')}
      </button>
    );
  }
  return undefined;
}

function errorRowNode(
  row: Extract<TranscriptRowModel, { _tag: 'Error' }>,
  {
    readOnly,
    submitting,
    retryDisabled,
    settledItems,
    settledTurnKeys,
    onRetryTurn,
    onOpenSettings,
    turnCards,
    sessionId,
  }: {
    turnCards?: TurnCardsSeat;
    /** The session whose conversation the failure belongs to: the image fixes are made on it. */
    sessionId: string;
    readOnly: boolean;
    /** A prompt sent while no turn ran is on its way: the turn it opens follows every failure shown. */
    submitting: boolean;
    retryDisabled: boolean;
    settledItems: readonly TranscriptItem[];
    settledTurnKeys: readonly string[];
    onRetryTurn(turnKey: string): void;
    onOpenSettings(section?: SettingsSection | null): void;
  }
): ReactNode {
  const errors = row.failures.map(({ item }) =>
    errorWithKind(
      String(item?.errorDetails || item?.detail || item?.message || item?.text || item?.label || t('Failed')),
      item?.errorKind
    )
  );
  const failureNotices = row.failures.map(({ item }) =>
    localizeSessionNotice((item?.errorKind as { failureNotice?: unknown } | undefined)?.failureNotice)
  );
  const lastItem = row.failures.at(-1)?.item;
  const summary =
    failureNotices.at(-1)?.text ||
    mediaRefusalText(
      (lastItem?.errorKind as { code?: unknown } | undefined)?.code,
      String(lastItem?.detail || lastItem?.errorDetails || '')
    ) ||
    undefined;
  // When every failure in the group carries a coded notice without a separate raw cause,
  // wrap as WordedError so the English fallback is not exposed under "Show details".
  const displayErrors =
    failureNotices.length > 0 && failureNotices.every((entry) => entry != null && !entry.detail)
      ? failureNotices.map((entry) => new WordedError(entry?.text ?? ''))
      : errors;
  const hasRetryInput =
    lastItem?.retryContinuation === true ||
    row.failures.some((failure) => turnPromptText(settledItems, settledTurnKeys, failure.turnKey));
  const reason = String(lastItem?.detail || '');
  const presentation = describeError(errors.at(-1));
  const failureKind = presentation.kind;
  // A refused image send names the images and offers the local fixes beside it (never a retry of the same refusal).
  const imageRefusal = imageRefusalOf(lastItem?.errorKind);
  const superseded = submitting || laterTurnFollows(settledItems, row.item);
  const stopLabel = composerStopLabel(failureKind);
  const quota = stopQuota(row.item);
  let notice: ReactNode;
  if (superseded) {
    notice = (
      <ErrorMarker
        className="transcript-error-notice"
        label={stopLabel ?? t('Turn failed')}
        errors={displayErrors}
        summary={summary}
        reason={reason}
      />
    );
  } else if (stopLabel && typeof quota?.provider === 'string') {
    // The composer's stop card owns the remedy; the transcript only marks where the turn stopped.
    const resetAt = Number(quota.resetAt) || Number(presentation.resetAt) || 0;
    notice = (
      <ErrorMarker
        className="transcript-error-notice"
        label={
          failureKind === 'quota' && resetAt > 0
            ? t('Usage limit reached · resets at {{time}}', { time: quotaResetLabel(resetAt) })
            : stopLabel
        }
        errors={displayErrors}
        severity="action"
        expandable={false}
      />
    );
  } else {
    const skipped = skippedFallbacksLine(lastItem);
    const providerName = (lastItem?.errorKind as { providerName?: unknown } | undefined)?.providerName;
    notice = (
      <ErrorNotice
        className="transcript-error-notice"
        errors={displayErrors}
        summary={summary}
        reason={reason}
        collapsed
        provider={typeof providerName === 'string' ? providerName : undefined}
        footnote={skipped?.line}
        footnoteTitle={skipped?.title}
        action={errorRemedy(failureKind, { readOnly, imageRefusal, sessionId, onOpenSettings })}
        onRetry={
          presentation.retryable && !readOnly && hasRetryInput && !transcriptRowArchived(row)
            ? () => onRetryTurn(row.turnKey)
            : undefined
        }
        retryDisabled={retryDisabled}
        role="status"
      />
    );
  }
  return seatsTurnEnd(row.turnChanges, turnCards) ? (
    <>
      {notice}
      {turnEndCards(row.turnChanges, turnCards)}
    </>
  ) : (
    notice
  );
}

/** Whether a row holds the seat of its turn's end cards: the row that carries them, shown or still held. Every other
 *  row holds none. */
function seatsTurnEnd(turnChanges: TurnChangesRef | undefined, turnCards: TurnCardsSeat | undefined): boolean {
  return Boolean(turnChanges || turnCards?.carries);
}

/** A turn's end cards under the row that ends it: its visualize cards, then its changed-files card. They come in one
 *  frame when the transcript shows the turn ended, and the row eases open to them; a row that arrives live with them
 *  grows from nothing (transcript-height-motion.tsx). The turn's status line follows the seat, where the working band
 *  it replaces stood: the row keeps that height through the change. */
function turnEndCards(turnChanges: TurnChangesRef | undefined, turnCards: TurnCardsSeat | undefined): ReactNode {
  const cardsRevealed = turnCards?.revealed !== false;
  return (
    <HeightSeat motionKey={cardsRevealed} turnEnd>
      {cardsRevealed ? seatTurnCards(turnCards) : null}
      {turnChanges && cardsRevealed ? (
        <PreviewedTurnChangesCard
          turnChanges={turnChanges}
          visualized={turnCards?.visualized}
          previewContext={turnCards?.previewContext}
        />
      ) : null}
    </HeightSeat>
  );
}

function toolActivityPartKey(part: ToolActivityPart, cardKey: string | undefined, seen: Map<string, number>): string {
  let base: string;
  if (part.tools) {
    const first = part.tools[0];
    base = `tools:${String(first?.id ?? first?.callId ?? first?.name ?? 'group')}`;
  } else if (part.asked) {
    // Keyed by its call as the card's slot is, so the record drawn there from an accepted answer stays mounted.
    base = `ask:${String(part.asked.callId ?? part.asked.id ?? 'asked')}`;
  } else {
    base = `ask:${cardKey ?? 'live'}`;
  }
  const count = seen.get(base) ?? 0;
  seen.set(base, count + 1);
  return count === 0 ? base : `${base}#${count}`;
}

function toolActivityRowNode(
  row: Extract<TranscriptRowModel, { _tag: 'ToolActivity' }>,
  {
    disclosureScope,
    settledItems,
    settledTurnKeys,
    liveItems,
    snapshot,
    liveOutput,
    questionCard,
    quietTools,
    turnCards,
    line,
    goesOn,
  }: {
    disclosureScope: string;
    settledItems: readonly TranscriptItem[];
    settledTurnKeys: readonly string[];
    liveItems: readonly TranscriptItem[];
    snapshot: ConversationView;
    liveOutput?: LiveShellOutput;
    questionCard?: ReactNode;
    quietTools: boolean;
    turnCards?: TurnCardsSeat;
    /** `ToolActivityGroup`'s `line` and `goesOn`. */
    line?: WorkingLine | null;
    goesOn?: boolean;
  }
): ReactNode {
  // Questions leave the tool roll-up: a waiting one is the live card, an
  // answered one stays as its summary.
  // Exactly one call holds the card (askUserCardKey).
  const cardKey = questionCard
    ? askUserCardKey(liveItems, questionCardCallId(questionCard, String(snapshot.toolApproval?.toolCallId ?? '')))
    : undefined;
  const steps = groupSteps(row);
  const parts = toolActivityParts(steps, cardKey !== undefined, cardKey);
  const record = turnRecordOf(settledItems, settledTurnKeys, row.turnKey);
  // The row's questions as it shows them: a card coming, leaving or turning into its record (drawn from an accepted
  // answer or brought by the state) eases the row.
  const settled = isSettledQuestionCard(questionCard);
  const shape = parts.map((part) => (part.tools ? 't' : part.asked || settled ? 'a' : 'w')).join('');
  if (!parts.length) return null;
  const only = parts.length === 1 ? parts[0]?.tools : undefined;
  if (only) {
    // A question left out of the row (no card of its own) leaves its calls without it; an untouched row keeps its array.
    const kept = only.length === steps.length && only.every((item, at) => item === steps[at]);
    return quietTools ? null : (
      <ToolTurnProvider {...record} visualized={turnCards?.visualized}>
        <HeightSeat motionKey={shape}>
          <ToolActivityGroup
            items={kept ? steps : only}
            groupKey={row.key}
            disclosureScope={disclosureScope}
            turnKey={row.turnKey}
            liveOutput={row.open === true ? liveOutput : undefined}
            line={line}
            running={row.open === true}
            goesOn={goesOn}
            made={row.made}
            bare={row.bare || row.apart}
          />
        </HeightSeat>
      </ToolTurnProvider>
    );
  }
  const lastPart = parts.at(-1);
  const firstTools = parts.find((part) => part.tools);
  const seenKeys = new Map<string, number>();
  return (
    <ToolTurnProvider {...record} visualized={turnCards?.visualized}>
      <HeightSeat motionKey={shape}>
        {parts.map((part) => {
          const key = toolActivityPartKey(part, cardKey, seenKeys);
          if (part.tools) {
            return quietTools ? null : (
              <ToolActivityGroup
                key={key}
                items={part.tools}
                groupKey={part === firstTools ? row.key : undefined}
                disclosureScope={disclosureScope}
                turnKey={row.turnKey}
                liveOutput={row.open === true && part === lastPart ? liveOutput : undefined}
              />
            );
          }
          if (part.asked) {
            return (
              <Fragment key={key}>
                <AskUserRecord item={part.asked} />
              </Fragment>
            );
          }
          return <Fragment key={key}>{questionCard}</Fragment>;
        })}
      </HeightSeat>
    </ToolTurnProvider>
  );
}

function assistantRowNode(
  row: Extract<TranscriptRowModel, { _tag: 'AssistantPart' }>,
  {
    disclosureScope,
    renderAssistantRow,
    snapshot,
    quietTools,
    turnCards,
    dayDividerAt,
    tail,
  }: {
    disclosureScope: string;
    renderAssistantRow?: (props: TranscriptAssistantRowProps) => ReactNode;
    snapshot: ConversationView;
    quietTools: boolean;
    turnCards?: TurnCardsSeat;
    dayDividerAt?: number;
    tail: boolean;
  }
): ReactNode {
  const sessionId = String(snapshot.sessionId || '').trim();
  const turnIdentity = submissionIdentity(row.turnKey);
  const assistantProps: TranscriptAssistantRowProps = {
    item: row.item,
    live: Boolean(row.live),
    revealKey: row.key,
    paced: true,
    // Only the last row reveals its text paced: once any row comes after a text, still arriving or still revealing, the
    // text shows whole in that commit and the row lands below it.
    followed: !tail,
    completion: row.completion,
    completionActivityKey: completionActivityKey(sessionId, turnIdentity),
    disclosureScope,
    ...(row.copyText !== undefined ? { responseCopyText: row.copyText } : {}),
    ...(row.toolless ? { toolless: true } : {}),
    ...(dayDividerAt ? { dayDividerAt } : {}),
    // A chat times its own bubbles.
    showTime: !quietTools,
  };
  // Coding mode: a turn's status line is the last thing of the turn, so with
  // cards the footer follows them instead of sitting inside the message, and
  // shows with them: the turn's end is drawn once, whole. Until then the live
  // band keeps its place (use-conversation-rows.ts endFooterHeld).
  const footerAfterCards =
    !quietTools &&
    (Boolean(row.turnChanges) || turnCards?.carries === true) &&
    Boolean(row.completion) &&
    row.item?.kind === 'assistant' &&
    showsResponseFooter(row.item, row.completion);
  if (footerAfterCards) assistantProps.footerAfterCards = true;
  const assistant = renderAssistantRow ? (
    renderAssistantRow(assistantProps)
  ) : (
    <TranscriptAssistantRow {...assistantProps} />
  );
  const cardsRevealed = turnCards?.revealed !== false;
  return seatsTurnEnd(row.turnChanges, turnCards) ? (
    <>
      {assistant}
      {turnEndCards(row.turnChanges, turnCards)}
      {footerAfterCards && cardsRevealed && row.item && row.completion ? (
        <TranscriptResponseFooter
          trailing
          revealKey={assistantProps.revealKey}
          item={row.item}
          completion={row.completion}
          completionActivityKey={assistantProps.completionActivityKey}
          copyText={row.copyText}
          toolless={row.toolless}
          trailingAction={
            row.turnChanges ? <TurnChangesFooterPill checkpointId={row.turnChanges.checkpointId} /> : undefined
          }
        />
      ) : null}
    </>
  ) : (
    assistant
  );
}

/** The working line in the header of the group it stands in, or over its turn's folded work (transcript-rows.ts `line`). */
export function hostedLineNode(
  row: ToolActivityRow | TurnWorkRow,
  { snapshot, optimisticActivityStartedAt }: { snapshot: ConversationView; optimisticActivityStartedAt: number },
  said: Parameters<WorkingLine>[0]
): ReactNode {
  return (
    <LiveActivity
      snapshot={snapshot}
      optimisticStartedAt={optimisticActivityStartedAt}
      turnKey={submissionIdentity(row.turnKey)}
      {...(row._tag === 'TurnWork' ? { fold: row, work: row.work, writing: row.writing } : { work: row })}
      said={said}
    />
  );
}

/** One projected row as elements. Row kinds are a closed set, so this dispatch
 *  is the whole mapping from the row model to the transcript's chrome. */
export function transcriptRowNode(
  row: TranscriptRowModel,
  {
    disclosureScope,
    optimisticActivityStartedAt,
    readOnly,
    renderAssistantRow,
    retryDisabled,
    settledItems,
    settledTurnKeys,
    liveItems = settledItems,
    snapshot,
    liveOutput,
    onRetryTurn,
    onOpenSettings,
    questionCard,
    quietTools = false,
    turnCards,
    dayDividerAt,
    tail = true,
    line,
    goesOn,
  }: {
    /** The working line, where the row is the group the turn is at work in (transcript-rows.ts `line`). */
    line?: WorkingLine | null;
    /** Something came after the row, a group the turn is not at work in (transcript-rows.ts `goesOnAfter`). */
    goesOn?: boolean;
    /** The row, or the reply a `BandRest` row follows, is the transcript's last but its working band (default): only its
     *  text reveals paced, and only its status line stands in the band's room. */
    tail?: boolean;
    /** The date shown above the row's message (transcriptDayDividerAt). */
    dayDividerAt?: number;
    /** Coding mode: the turn's visualize cards, seated above its changed-files card. */
    turnCards?: TurnCardsSeat;
    /** Agent mode: no tool rows; only a question that needs the user shows. */
    quietTools?: boolean;
    disclosureScope: string;
    optimisticActivityStartedAt: number;
    readOnly: boolean;
    renderAssistantRow?: (props: TranscriptAssistantRowProps) => ReactNode;
    retryDisabled: boolean;
    /** The rows shown and their own turn keys: a row's retry and turn record are read from them. */
    settledItems: readonly TranscriptItem[];
    settledTurnKeys: readonly string[];
    /** The live rows, when the rows shown are a history window: the pending question's call is among them. */
    liveItems?: readonly TranscriptItem[];
    snapshot: ConversationView;
    /** What the running shell call prints, heard by its own row (desktop-snapshot-store.ts paneShellOutput). */
    liveOutput?: LiveShellOutput;
    onRetryTurn(turnKey: string): void;
    onOpenSettings(section?: SettingsSection | null): void;
    /** The pending ask_user card, shown where its tool call sits. */
    questionCard?: ReactNode;
  }
): ReactNode {
  if (row._tag === 'TurnGap') {
    return <div className="transcript-turn-gap" aria-hidden="true" />;
  }
  if (row._tag === 'BandRest') {
    return (
      <div
        key={tail ? 'rest' : 'whole'}
        ref={fitBandRest}
        className={BAND_REST}
        data-whole={tail ? undefined : 'true'}
        aria-hidden="true"
      />
    );
  }
  if (row._tag === 'Error') {
    return errorRowNode(row, {
      readOnly,
      submitting: optimisticActivityStartedAt > 0,
      retryDisabled,
      settledItems,
      settledTurnKeys,
      onRetryTurn,
      onOpenSettings,
      turnCards,
      sessionId: String(snapshot.sessionId || ''),
    });
  }
  if (row._tag === 'TurnWork') return <TurnWorkLine row={row} line={line ?? undefined} />;
  if (row._tag === 'Thinking') {
    if (row.hosted) return null;
    if (row.above) return <div className="live-activity-slot" data-busy="true" />;
    return (
      <div className="live-activity-slot" data-busy="true">
        <LiveActivity
          snapshot={snapshot}
          optimisticStartedAt={optimisticActivityStartedAt}
          turnKey={submissionIdentity(row.turnKey)}
          work={row.work}
          writing={row.writing}
        />
      </div>
    );
  }
  if (row._tag === 'UserMessage') {
    return (
      <TranscriptRow
        item={row.item}
        disclosureScope={disclosureScope}
        attachedUser={row.attachedUser}
        dayDividerAt={dayDividerAt}
        showTime={!quietTools}
      />
    );
  }
  if (row._tag === 'ToolActivity') {
    return toolActivityRowNode(row, {
      disclosureScope,
      settledItems,
      settledTurnKeys,
      liveItems,
      snapshot,
      liveOutput,
      questionCard,
      quietTools,
      turnCards,
      line,
      goesOn,
    });
  }
  return assistantRowNode(row, {
    disclosureScope,
    renderAssistantRow,
    snapshot,
    quietTools,
    turnCards,
    dayDividerAt,
    tail,
  });
}

/** The turn's visualize cards, seated once above its changed-files card. */
function seatTurnCards(turnCards?: TurnCardsSeat): ReactNode {
  if (!turnCards) return null;
  turnCards.placed = true;
  return turnCards.cards;
}
