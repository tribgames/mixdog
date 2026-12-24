import { ChevronDown, GitCommitHorizontal, GitPullRequest, SlidersHorizontal, Undo2, Upload } from 'lucide-react';
import { parseIslandGitRequestText } from './island-git-request';
import {
  memo,
  type ReactNode,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { useAttachmentContextMenu } from './attachment-context-menu';
import { MarkdownOpenFileContext, MarkdownSessionContext, MarkdownTranscriptItemContext } from './MarkdownLink';
import type { TranscriptItem } from './desktop-types';
import { t } from './i18n';
import { ChatSentAtContext, MessageTime, TranscriptDayDivider } from './transcript-message-time';
import { useRoomContacts } from './agent-room-parts';
import { stripAgentMessageEnvelope } from '../shared/core-src/runtime/shared/agent-message-envelope.mjs';
import { NoticeDetailDisclosure } from './ErrorNotice';
import { localizeSessionNotice } from './session-notice';
import MarkdownBody from './MarkdownBody';
import { MarkdownResponse } from './MarkdownResponse';
import type { MarkdownAstRoot } from './markdown-ast';
import {
  dropStreamFadeTimeline,
  holdFadesWhileSelected,
  type StreamFadeTimeline,
  streamFadeTimeline,
  watchStreamFadeTimeline,
} from './markdown-stream-fade';
import {
  canSyncParseMarkdown,
  parseStreamingMarkdownAst,
  preloadSyncMarkdownParser,
  readCachedStreamingMarkdownAst,
  subscribeSyncMarkdownParser,
  SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS,
  syncMarkdownParserLoad,
} from './markdown-worker-client';
import { CopyControl } from './transcript-primitives';
import { useTranscriptTextReveal } from './use-transcript-text-reveal';
import { CompletionStatus, ModelSwitchDivider, useTurnEndWaiting } from './transcript-status';
import { replyEndedAt, useTurnLoopEnd } from './turn-loop';
import { ToolCard } from './transcript-tool-ui';
import { SteerStatus } from './transcript-steer-status';
import { AppliedSkills, SkillMentionText, appliedSkillsOf } from './composer-skill-mentions';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { isInternalTranscriptDisplayText, isProcessRestartStatusText, isTranscriptCancelledStatusText } from '../../../../packages/protocol-client/src/shared/tool-execution-contract.mjs';
import { historyPositionOf, isTranscriptUndrawnToolRow } from '../../../../packages/protocol-client/src/rows.ts';
import { stripInjectedDisplayText, stripSessionEnvelope } from '../shared/session-title.mjs';
import { routineNoticeText } from './routine-notice';
import { RoomAddressChip, RoomTranscriptRow } from './agent-room-transcript';
import { HeldRequestCard } from './ApprovalCard';
import { HeightSeat } from './transcript-height-motion';
import { fitBandRestUnder, leadsIn } from './transcript-list-geometry';
import { useKeepReadingPoint } from './transcript-reading-point';
import { AgentTaskLine } from './agent-task-line';
import { MessageReactions, messageReactionsOf } from './message-reactions';
import { asRecord } from './text-format';
import { draftWithReplyQuotes, splitLeadingQuotes } from './reply-quotes';
import { isForkTarget, isUndoTarget, useMessageUndo } from './message-undo';
import { FoldedFindHint } from './conversation-find-hint';
import { RowOverflowMenu } from './RowOverflowMenu';

export { routineNoticeText };
export { loadAttachmentThumbnail, ReturnedAttachments } from './transcript-attachments';
import {
  extractEscapedFileMarkers,
  extractImageMarkers,
  extractPastedTextMarkers,
  extractTweaksLines,
  ReturnedAttachments,
  SentAttachments,
  splitInlinePastes,
  stripImagePlaceholders,
  stripImageTokens,
  useSentPastedTexts,
} from './transcript-attachments';

// StreamingMarkdownBody already loads the same renderer in this module.
// Wrapping history in React.lazy suspended even after preloading completed,
// holding the first transcript behind React's fallback reveal throttle.
export { MarkdownBody };

export const SENT_PASTE_PREVIEW_LINES = 20;

/** A paste's first `SENT_PASTE_PREVIEW_LINES` lines, and the lines after them (null when it has no more), each joined by
 *  '\n' as split: only the line breaks up to the cut are looked for. */
export function sentPastePreview(text: string): { head: string; rest: string | null } {
  let cut = -1;
  for (let line = 0; line < SENT_PASTE_PREVIEW_LINES; line += 1) {
    cut = text.indexOf('\n', cut + 1);
    if (cut < 0) return { head: text, rest: null };
  }
  return { head: text.slice(0, cut), rest: text.slice(cut + 1) };
}

/** A sent paste inline; past 20 lines only the first 20 are rendered until expanded. */
export function SentPasteBlock({ text }: { text?: string }) {
  const id = useId();
  const [expanded, setExpanded] = useState(false);
  const keepReadingPoint = useKeepReadingPoint();
  const control = useRef<HTMLButtonElement>(null);
  const full = text ?? '';
  const { head, rest } = sentPastePreview(full);
  const long = rest !== null;
  const collapsed = long && !expanded;
  const toggle = (point: Element) => keepReadingPoint(point, () => setExpanded((value) => !value));
  return (
    <>
      <p id={id} className={collapsed ? 'message-pasted-text message-pasted-text-collapsed' : 'message-pasted-text'}>
        {collapsed ? head : full}
      </p>
      {long && (
        <button
          ref={control}
          type="button"
          className="message-pasted-toggle"
          aria-expanded={expanded}
          aria-controls={id}
          onClick={(event) => toggle(event.currentTarget)}
        >
          {t(expanded ? 'Show less' : 'Show more')}
          <ChevronDown size={12} aria-hidden="true" />
        </button>
      )}
      {/* The hint goes as the paste opens: the toggle, which stays, holds the reader's place. */}
      <FoldedFindHint
        folded={collapsed}
        text={() => rest ?? ''}
        onOpen={() => control.current && toggle(control.current)}
      />
    </>
  );
}

function useStreamFade(
  key: string,
  text: string,
  streaming: boolean,
  revision: number,
  joined: boolean,
  row: RefObject<HTMLElement | null>
): { timeline: StreamFadeTimeline | null; live: boolean } {
  // What shows as the row mounts was not revealed here (it showed before, or arrived before the row was seen): it opens
  // unfaded.
  const joinedText = joined ? text : undefined;
  const timeline = key ? streamFadeTimeline(key, streaming, joinedText) : null;
  const now = performance.now();
  const live =
    streaming || (timeline ? timeline.held || timeline.owes(text.length) || timeline.visibleUntil(now) > 0 : false);
  // The row follows the timeline only while it is live: once its fades ended nothing holds it.
  const followed = live ? timeline : null;
  const subscribe = useCallback(
    (listener: () => void) => (followed ? watchStreamFadeTimeline(key, followed, listener) : () => {}),
    [key, followed]
  );
  // A streaming row is live whatever its timeline shows: only an ended one reads it to know when to let go.
  const read = streaming ? null : followed;
  const version = useCallback(() => read?.version ?? 0, [read]);
  useSyncExternalStore(subscribe, version, version);
  const pass = timeline ? timeline.read(text, now, revision, !streaming) : null;
  const [fadeTick, fadeEnded] = useState(0);
  const visibleUntil = timeline && !streaming && live ? timeline.visibleUntil(now) : 0;
  useLayoutEffect(() => {
    if (timeline && pass) timeline.commit(pass);
  }, [timeline, pass]);
  useEffect(() => {
    if (!timeline || streaming || !live || !visibleUntil) return undefined;
    const delay = Math.max(0, Math.ceil(visibleUntil - performance.now()));
    const timer = setTimeout(() => fadeEnded(fadeTick + 1), delay);
    return () => clearTimeout(timer);
  }, [timeline, streaming, live, visibleUntil, fadeTick]);
  useEffect(() => {
    if (!timeline || !live) return undefined;
    return holdFadesWhileSelected(timeline, () => row.current);
  }, [timeline, live, row]);
  useEffect(() => {
    if (timeline && !live) dropStreamFadeTimeline(key);
  }, [timeline, live, key]);
  return { timeline: live ? timeline : null, live };
}

export function transcriptItemsEqual(previous: TranscriptItem | undefined, next: TranscriptItem | undefined): boolean {
  // Snapshot deltas preserve identity, avoiding retained value copies of large
  // tool outputs while still making every replacement a render boundary.
  return previous === next;
}

/** The note under a sent message that lost the full-size original of some images (`originalImagesMissing`, the count the core
 *  recorded on the message itself): the same sentence on every reload and device, in the reader's language. Null when the
 *  message lost none. */
export function originalImagesMissingText(count: unknown): string | null {
  if (typeof count !== 'number' || !Number.isInteger(count) || count < 1) return null;
  return count === 1
    ? t('The full-size original of an image could not be found, so it was sent at its smaller size.')
    : t('The full-size originals of {{count}} images could not be found, so they were sent at their smaller size.', {
        count,
      });
}

function gitRequestIcon(action: string) {
  if (action === 'pr') return GitPullRequest;
  if (action === 'commit-push') return Upload;
  return GitCommitHorizontal;
}

const WEBHOOK_FENCE_RE =
  /(?:The block between the WEBHOOK_UNTRUSTED_DATA markers[^\n]*\n+)?<<<WEBHOOK_UNTRUSTED_DATA_BEGIN>>>\n?([\s\S]*?)\n?<<<WEBHOOK_UNTRUSTED_DATA_END>>>/;

function extractWebhookPayload(text: string): { text: string; payload: string } {
  const match = WEBHOOK_FENCE_RE.exec(text);
  if (!match) return { text, payload: '' };
  const stripped = (text.slice(0, match.index) + text.slice(match.index + match[0].length))
    .replace(/\n{3,}/g, '\n\n')
    .trim();
  return { text: stripped, payload: (match[1] || '').trim() };
}

export function userTranscriptDisplayText(item: TranscriptItem): string {
  // A bot's message shows what it said, not the envelope it travelled in.
  const said = item.fromAgent ? stripAgentMessageEnvelope(item.text) : String(item.text || '');
  return stripInjectedDisplayText(stripSessionEnvelope(said))
    .replace(/[ \t]+\r?\n/g, '\n')
    .replace(/\r?\n{3,}/g, '\n\n')
    .trim();
}

export function isVisibleTranscriptItem(item: TranscriptItem | undefined): boolean {
  if (!item) return false;
  let visible = visibleItems.get(item);
  if (visible === undefined) {
    visible = readsVisible(item);
    visibleItems.set(item, visible);
  }
  return visible;
}

/** Whether an item has a row, by the item: read once (an item does not change; a changed row is another object). */
const visibleItems = new WeakMap<TranscriptItem, boolean>();

function readsVisible(item: TranscriptItem): boolean {
  if (item.kind === 'tool') {
    const members = Array.isArray(item.toolMembers) ? item.toolMembers : [];
    const hiddenAggregate = item.aggregate === true && members.length > 0 && members.every(isTranscriptUndrawnToolRow);
    return !isTranscriptUndrawnToolRow(item) && !hiddenAggregate;
  }
  if (item.kind === 'statusdone' || item.kind === 'turndone' || item.kind === 'notice') return true;
  // A reply of only whitespace has no row after a reload either.
  if (item.kind === 'assistant') return Boolean(String(item.text ?? '').trim());
  if (item.kind !== 'user') return false;
  const metadataRecord =
    item.metadata && typeof item.metadata === 'object' ? (item.metadata as Record<string, unknown>) : null;
  const sourceText = String(item.text || '');
  const text = userTranscriptDisplayText(item);
  return !(
    (Boolean(sourceText.trim()) && !text && !(Array.isArray(item.images) && item.images.length > 0)) ||
    /^(?:system|developer|synthetic|internal|hidden)$/i.test(String(item.role || item.kind || '')) ||
    item.internal === true ||
    item.hidden === true ||
    item.synthetic === true ||
    metadataRecord?.internal === true ||
    metadataRecord?.hidden === true ||
    metadataRecord?.synthetic === true ||
    // A row a person typed shows whatever its text. Any other row is judged by its look, as 1.5.0 judged it; TUI parity: the
    // loose completion-wrapper shape hides RUNTIME-injected rows only.
    (item.typed !== true && isInternalTranscriptDisplayText(text, { lenientWrapper: false }))
  );
}

export function transcriptSourceLabel(item: TranscriptItem): string {
  if (item.kind !== 'user' || item.fromAgent) return '';
  return String(item.sender || '').toLowerCase() === 'lead' ? 'LEAD' : '';
}

/** The name of the bot that sent a user-kind row (trusted romAgent metadata), where a
 *  lead's brief would read LEAD. */
function BotSourceLabel({ agentId }: { agentId: string }) {
  const { label } = useRoomContacts(true);
  return <small className="message-source">{label(agentId).name}</small>;
}

const streamingRowCounts = new Map<string, number>();
const streamingRowListeners = new Map<string, Set<() => void>>();

function notifyRowStreaming(key: string): void {
  for (const listener of [...(streamingRowListeners.get(key) ?? [])]) listener();
}

export function subscribeRowStreaming(key: string, listener: () => void): () => void {
  if (!key) return () => {};
  let bucket = streamingRowListeners.get(key);
  if (!bucket) {
    bucket = new Set();
    streamingRowListeners.set(key, bucket);
  }
  bucket.add(listener);
  return () => {
    bucket.delete(listener);
    if (bucket.size === 0 && streamingRowListeners.get(key) === bucket) streamingRowListeners.delete(key);
  };
}

export function isRowVisuallyStreaming(key: string): boolean {
  return Boolean(key && (streamingRowCounts.get(key) ?? 0) > 0);
}

const stampedAt = (value: unknown): number =>
  typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0;

/** Whether a settled reply carries a response footer (status line + copy). */
export function showsResponseFooter(item: TranscriptItem, completion?: TranscriptItem): boolean {
  return item.kind === 'assistant' && !item.streaming && Boolean(completion) && isVisibleTranscriptItem(item);
}

/** The message's "More actions" menu; forking lives there instead of as a button of its own. */
function ForkControl({ onFork, className = 'message-actions' }: { onFork(): void; className?: string }) {
  return (
    <RowOverflowMenu
      label={t('More actions')}
      tooltip={t('More actions')}
      className={className}
      items={[{ id: 'fork', label: t('Fork from here'), onSelect: onFork }]}
    />
  );
}

/** Forks a new session holding the conversation through this reply's turn. */
export function ReplyForkControl({
  item,
  completion,
  className,
}: {
  item: TranscriptItem;
  completion?: TranscriptItem;
  className?: string;
}) {
  const fork = useMessageUndo()?.fork;
  const position = historyPositionOf(item) ?? historyPositionOf(completion);
  if (!fork || !position) return null;
  return <ForkControl className={className} onFork={() => fork({ throughPosition: position })} />;
}

/** The response footer: the turn's status line and copy control. One
 *  element for waiting and complete alike, so the swap never remounts it. */
export function TranscriptResponseFooter({
  item,
  completion,
  completionActivityKey,
  trailing = false,
  revealKey = '',
  trailingAction,
  copyText,
  showTime = true,
  toolless = false,
}: {
  item: TranscriptItem;
  completion: TranscriptItem;
  /** Shows when the turn ended (a chat times its bubbles itself). */
  showTime?: boolean;
  /** The turn did no tool work: its end reads no "Worked for". */
  toolless?: boolean;
  /** What Copy response writes: the whole turn's replies (default: this item's text). */
  copyText?: string;
  completionActivityKey?: string;
  /** Rendered after the turn's cards rather than inside the message. */
  trailing?: boolean;
  /** Row reveal key of the closing assistant part so a trailing footer waits
   *  until paced text drain / final parse finishes before showing Completed. */
  revealKey?: string;
  /** Inline 24px action rendered in the footer's existing row (e.g. held shell-only turn changes). */
  trailingAction?: ReactNode;
}) {
  const subscribe = useCallback(
    (listener: () => void) => (trailing && revealKey ? subscribeRowStreaming(revealKey, listener) : () => {}),
    [trailing, revealKey]
  );
  const getStreaming = useCallback(
    () => (trailing && revealKey ? isRowVisuallyStreaming(revealKey) : false),
    [trailing, revealKey]
  );
  const rowStreaming = useSyncExternalStore(subscribe, getStreaming, () => false);
  const loop = useTurnLoopEnd(completion);
  const waitingOn = useTurnEndWaiting(completion, loop);
  const footer = useRef<HTMLElement>(null);
  const line = rowStreaming ? '' : waitingOn ? 'waiting' : toolless ? 'time' : 'worked';
  // A status phrase takes more of the live band's room than the time alone. As it gives way, that room goes to the list's
  // end in the same commit, or stays under the line where another row (a divider) ends the list: no row above drops by it.
  const led = useRef(false);
  useLayoutEffect(() => {
    const row = line && footer.current?.closest('.transcript-virtual-row');
    if (!row) return;
    const wasLed = led.current;
    led.current = leadsIn(row);
    const taken = fitBandRestUnder(row);
    footer.current?.toggleAttribute('data-keeps-room', wasLed && !led.current && !taken);
  }, [line]);
  if (rowStreaming) return null;
  const text = copyText ?? String(item.text || '');
  // A loop still waiting has not ended.
  const loopWaiting = Boolean(loop && waitingOn);
  const endedAt = showTime && !loopWaiting ? replyEndedAt(item, completion, loop) : 0;
  return (
    // biome-ignore lint/a11y/useSemanticElements: the footer names a group of response details; a <fieldset> would restyle it.
    <footer
      ref={footer}
      className={trailing ? 'response-footer response-footer-trailing' : 'response-footer'}
      role="group"
      aria-label={t('Response details')}
    >
      <CompletionStatus item={completion} completionActivityKey={completionActivityKey} toolless={toolless} />
      {trailingAction}
      {endedAt ? <MessageTime at={endedAt} className="response-time" /> : null}
      {text && <CopyControl value={text} label="Copy response" className="message-actions response-copy" />}
      <ReplyForkControl item={item} completion={completion} />
    </footer>
  );
}

function NoticeRow({ item, sessionId }: { item: TranscriptItem; sessionId: string }) {
  if (item.room) {
    return (
      <>
        <RoomTranscriptRow item={item} />
        {/* The files a member's turn produced, under its speech. */}
        {item.room.kind === 'speech' ? <ReturnedAttachments records={item.attachments} /> : null}
      </>
    );
  }
  // A held request of an unattended run waits as an approval card; decided, the row eases to the notice recording it.
  const held = asRecord(item.heldRequest);
  if (held) {
    const waiting = held.status === 'pending';
    return (
      <HeightSeat motionKey={waiting}>
        {waiting ? <HeldRequestCard held={held} sessionId={sessionId} /> : noticeBody(item)}
      </HeightSeat>
    );
  }
  return noticeBody(item);
}

function noticeBody(item: TranscriptItem): ReactNode {
  const task = asRecord(item.routine);
  // A task report's files stay in its session: the card says how many.
  if (task?.kind === 'task') return <AgentTaskLine routine={task} />;
  const tone = item.tone === 'error' || item.tone === 'warn' ? item.tone : '';
  const routine = routineNoticeText(item.routine);
  const coded = routine == null ? localizeSessionNotice(item) : null;
  const body = routine ?? coded?.text ?? item.text;
  const rawDetail =
    coded?.detail ?? (typeof item.detail === 'string' && item.detail.trim() ? item.detail.trim() : undefined);
  const detail = rawDetail && rawDetail !== body ? rawDetail : undefined;
  if (coded && (coded.code === 'route-switched' || coded.code === 'route-recovered')) {
    return <ModelSwitchDivider label={coded.text} detail={detail} />;
  }
  return (
    <div className={`notice ${tone}`} role={item.tone === 'error' ? 'alert' : 'status'}>
      {body}
      {detail ? <NoticeDetailDisclosure details={[detail]} /> : null}
    </div>
  );
}

function useRowStreaming(
  item: TranscriptItem,
  revealKey: string,
  paced: boolean,
  followed: boolean,
  row: RefObject<HTMLElement | null>
) {
  const assistant = item.kind === 'assistant';
  const rawText = assistant ? String(item.text || '') : '';
  const streamedHere = useRef(false);
  const cachedFinal = useRef<{ text: string; root: MarkdownAstRoot } | null>(null);
  if (assistant && item.streaming) {
    streamedHere.current = true;
    cachedFinal.current = null;
  }
  const parserLoad = useSyncExternalStore(subscribeSyncMarkdownParser, syncMarkdownParserLoad, syncMarkdownParserLoad);
  const ending = streamedHere.current && !item.streaming;
  if (ending && typeof parserLoad === 'object') throw parserLoad.error;
  const [resolvedFinal, setResolvedFinal] = useState<{ text: string; root: MarkdownAstRoot } | null>(null);
  const waitingForParser = ending && parserLoad !== 'ready';
  let knownFinalRoot: MarkdownAstRoot | null = null;
  if (ending && parserLoad === 'ready' && rawText) {
    if (resolvedFinal?.text === rawText) knownFinalRoot = resolvedFinal.root;
    else if (cachedFinal.current?.text === rawText) knownFinalRoot = cachedFinal.current.root;
    else knownFinalRoot = readCachedStreamingMarkdownAst(rawText);
  }
  // Long or math-bearing endings parse off-thread: the row stays live, its whole text revealing from the completion on,
  // until the parse lands and it settles.
  const waitingForFinalParse =
    ending &&
    parserLoad === 'ready' &&
    Boolean(rawText) &&
    !knownFinalRoot &&
    (rawText.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS || !canSyncParseMarkdown(rawText));
  const awaitingFinal = waitingForParser || waitingForFinalParse;
  useEffect(() => {
    if (waitingForParser) void preloadSyncMarkdownParser();
  }, [waitingForParser]);
  useEffect(() => {
    if (!waitingForFinalParse) return undefined;
    let active = true;
    void parseStreamingMarkdownAst(rawText).then((root) => {
      if (active) setResolvedFinal({ text: rawText, root });
    });
    return () => {
      active = false;
    };
  }, [waitingForFinalParse, rawText]);
  // The reply's end times the reveal of what still waits (REVEAL_END_MS), whatever its parse takes.
  const revealed = useTranscriptTextReveal({
    key: assistant ? revealKey : '',
    text: rawText,
    // Rows come after it: what it holds shows whole now, as if it had ended.
    streaming: Boolean(item.streaming) && !followed,
    paced: paced && !followed,
    // The live text's source tells a rewrite from growth (protocol-client's `textEpoch`).
    source: item.textEpoch,
  });
  const streaming = Boolean(item.streaming) || awaitingFinal || revealed.draining;
  // Once settled, end the streaming-to-settled handoff so a later AST cache reclaim and rerender cannot take the row
  // back to waiting for its parse.
  useLayoutEffect(() => {
    if (!assistant) return;
    if (!streaming) {
      streamedHere.current = false;
      cachedFinal.current = null;
      // The settled body keeps what it built from it.
      setResolvedFinal(null);
    } else if (ending && knownFinalRoot) {
      cachedFinal.current = { text: rawText, root: knownFinalRoot };
    }
  }, [assistant, streaming, ending, knownFinalRoot, rawText]);
  const visualStreaming = assistant && Boolean(revealKey) && streaming;
  useLayoutEffect(() => {
    if (!visualStreaming) return undefined;
    const prior = streamingRowCounts.get(revealKey) ?? 0;
    streamingRowCounts.set(revealKey, prior + 1);
    if (prior === 0) notifyRowStreaming(revealKey);
    return () => {
      const next = (streamingRowCounts.get(revealKey) ?? 0) - 1;
      if (next > 0) {
        streamingRowCounts.set(revealKey, next);
      } else {
        streamingRowCounts.delete(revealKey);
        notifyRowStreaming(revealKey);
      }
    };
  }, [visualStreaming, revealKey]);
  const finalRoot = !streaming && knownFinalRoot && revealed.text === rawText ? knownFinalRoot : null;
  const fade = useStreamFade(
    assistant && paced && !followed ? revealKey : '',
    revealed.text,
    streaming,
    revealed.revision,
    revealed.joined,
    row
  );
  const live = assistant && fade.live;
  const previousStreaming = useRef(streaming);
  const announceSettled = previousStreaming.current && !streaming;
  useEffect(() => {
    previousStreaming.current = streaming;
  }, [streaming]);
  return { streaming, revealed, finalRoot, fade, live, announceSettled };
}

function foldUserContent(item: TranscriptItem, text: string, pastedTexts: readonly (string | undefined)[]) {
  const attachedImages = Array.isArray(item.images) ? item.images : [];
  const imageMarkers = extractImageMarkers(text);
  const markerChips = attachedImages.length > 0 ? [] : imageMarkers.chips;
  const userDisplayText =
    attachedImages.length > 0 ? stripImagePlaceholders(stripImageTokens(imageMarkers.text)) : imageMarkers.text;
  const pastedFold = extractPastedTextMarkers(userDisplayText, pastedTexts);
  const fileFold = extractEscapedFileMarkers(pastedFold.text);
  const tweaksFold = extractTweaksLines(extractWebhookPayload(fileFold.text).text);
  return { attachedImages, markerChips, pastedFold, fileFold, tweaksFold };
}

/** A user row's text as the row shows it: quotes, typed text with each inline paste expanded, tweaks lines. */
function userCopyText(
  sent: ReturnType<typeof splitLeadingQuotes>,
  tweaksLines: readonly string[],
  pastedTexts: readonly (string | undefined)[]
): string {
  const parts = splitInlinePastes(sent.rest).map((part) =>
    'paste' in part ? (pastedTexts[part.paste] ?? '') : part.text.trim()
  );
  return draftWithReplyQuotes(sent.quotes, [...parts, ...tweaksLines].join('\n'));
}

/** The actions under a user row, in its one foot line (.message-user-foot) before the steer line: each its own
 *  icon, with or without hover. */
function UserMessageActions({ item, copyText }: { item?: TranscriptItem; copyText: string }) {
  const undo = useMessageUndo();
  const position = item && undo?.available && isUndoTarget(item) ? historyPositionOf(item) : undefined;
  const fork = item && undo?.fork && isForkTarget(item) ? undo.fork : undefined;
  // Only the reader's own words go back to the composer.
  const forkText = item && isUndoTarget(item) ? copyText : undefined;
  const forkFrom = fork && item ? historyPositionOf(item) : undefined;
  if (!copyText && !position && !forkFrom) return null;
  const openUndo = (anchor: HTMLElement | null) => {
    if (position) undo?.open({ position, text: copyText }, anchor);
  };
  return (
    <div className="message-user-actions">
      {copyText && <CopyControl value={copyText} label="Copy message" className="message-actions" />}
      {fork && forkFrom && (
        <ForkControl onFork={() => fork({ beforePosition: forkFrom }, forkText)} />
      )}
      {position && (
        <button
          type="button"
          className="message-actions"
          data-undo-position={position}
          aria-label={t('Action: Undo')}
          data-tooltip={t('Action: Undo')}
          data-tooltip-side="top"
          onClick={(event) => openUndo(event.currentTarget)}
        >
          <Undo2 size={14} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}

const NO_USER_FOLD: ReturnType<typeof foldUserContent> = {
  attachedImages: [],
  markerChips: [],
  pastedFold: { text: '', chips: [] },
  fileFold: { text: '', chips: [] },
  tweaksFold: { text: '', lines: [] },
};

export const TranscriptRow = memo(
  function TranscriptRow({
    item,
    completion,
    completionActivityKey = '',
    attachedUser = false,
    disclosureScope = '',
    revealKey = '',
    paced = false,
    followed = false,
    footerAfterCards = false,
    responseCopyText,
    dayDividerAt,
    showTime = false,
    toolless = false,
  }: {
    /** The message opens a local day: its date shown above it (transcriptDayDividerAt). */
    dayDividerAt?: number;
    /** A prompt shows when it was sent in its foot line, a reply when its turn ended in its footer (the coding
     *  transcript; a chat gives its bubbles their times itself, a user's by ChatSentAtContext). */
    showTime?: boolean;
    /** The turn did no tool work (TranscriptResponseFooter `toolless`). */
    toolless?: boolean;
    /** What the response footer copies: the turn's replies (TranscriptResponseFooter `copyText`). */
    responseCopyText?: string;
    /** The turn's cards follow this row: its response footer is rendered by the
     *  caller after them (TranscriptResponseFooter), not inside the message. */
    footerAfterCards?: boolean;
    /** Row key of an assistant part: its reveal and fade identity. */
    revealKey?: string;
    /** The coding transcript: a live part reveals in paced steps and its new
     *  words fade in; elsewhere received text shows whole, unfaded. */
    paced?: boolean;
    /** Rows come after it: everything its text holds shows at once, as received (no reveal hold, pacing or coalescing). */
    followed?: boolean;
    item: TranscriptItem;
    completion?: TranscriptItem;
    completionActivityKey?: string;
    attachedUser?: boolean;
    disclosureScope?: string;
  }) {
    const chatSentAt = useContext(ChatSentAtContext);
    const sessionScope = useContext(MarkdownSessionContext);
    const { texts: pastedTexts, records: pastedTokenRecords } = useSentPastedTexts(item, sessionScope);
    const rowRef = useRef<HTMLElement>(null);
    const { streaming, revealed, finalRoot, fade, live, announceSettled } = useRowStreaming(
      item,
      revealKey,
      paced,
      followed,
      rowRef
    );
    const { menuProps, menuElement } = useAttachmentContextMenu(useContext(MarkdownOpenFileContext));
    if (item.kind === 'tool') return <ToolCard item={item} disclosureScope={disclosureScope} />;
    if (item.kind === 'statusdone' || item.kind === 'turndone') {
      return <CompletionStatus item={item} />;
    }
    if (item.kind === 'notice') return <NoticeRow item={item} sessionId={sessionScope} />;
    if (item.kind !== 'user' && item.kind !== 'assistant') return null;
    const user = item.kind === 'user';
    const sourceLabel = transcriptSourceLabel(item);
    const text = user ? userTranscriptDisplayText(item) : String(item.text || '');
    if (user && isTranscriptCancelledStatusText(text)) {
      const cause = isProcessRestartStatusText(text) ? 'restart' : undefined;
      return (
        <CompletionStatus item={{ kind: 'turndone', status: 'cancelled', cause, elapsedMs: 0 } as TranscriptItem} />
      );
    }
    if (!isVisibleTranscriptItem(item)) return null;
    const gitRequest = user ? parseIslandGitRequestText(text) : null;
    // A message still waiting to be sent, or not sent, is not in the conversation yet: it has no time.
    const ownSentAt = user && showTime && !item.steer ? stampedAt(item.at) : 0;
    const sentAt = chatSentAt ?? ownSentAt;
    const sentTime = sentAt ? <MessageTime at={sentAt} className="message-time" /> : null;
    if (gitRequest) {
      const RequestIcon = gitRequestIcon(gitRequest.action);
      return (
        <>
          {dayDividerAt ? <TranscriptDayDivider at={dayDividerAt} /> : null}
          <article className={`message user ${item.pending ? 'pending' : ''}`}>
            <div className="message-body island-git-request">
              <RequestIcon size={14} aria-hidden="true" />
              <b>{gitRequest.label}</b>
              {gitRequest.meta ? <span className="island-git-request-meta">{gitRequest.meta}</span> : null}
            </div>
            <div className="message-user-foot">
              <UserMessageActions copyText={gitRequest.label} />
              {sentTime}
            </div>
          </article>
        </>
      );
    }
    const showFooter = !user && !streaming && Boolean(completion);
    const { attachedImages, markerChips, pastedFold, fileFold, tweaksFold } = user
      ? foldUserContent(item, text, pastedTexts)
      : NO_USER_FOLD;
    // The passages a message quotes from a reply lead it as `> ` blocks.
    const sent = splitLeadingQuotes(tweaksFold.text);
    const appliedSkills = user ? appliedSkillsOf(item) : [];
    const reactions = user ? messageReactionsOf(item) : [];
    const originalMissingNote = user ? originalImagesMissingText(item.originalImagesMissing) : null;
    return (
      <>
        {dayDividerAt ? <TranscriptDayDivider at={dayDividerAt} /> : null}
        <article
          ref={rowRef}
          className={`message ${user ? 'user' : 'assistant'} ${sourceLabel || (user && item.fromAgent) ? 'sourced-message' : ''} ${streaming || live ? 'streaming' : 'settled'} ${item.pending ? 'pending' : ''} ${user && attachedUser ? 'attached-user' : ''}`}
          aria-live={streaming || announceSettled ? 'off' : undefined}
          aria-busy={item.pending === true ? 'true' : undefined}
        >
          {sourceLabel && <small className="message-source">{sourceLabel}</small>}
          {user && item.fromAgent ? <BotSourceLabel agentId={item.fromAgent} /> : null}
          {user && item.room?.to?.length ? <RoomAddressChip room={item.room} fromUser /> : null}
          {user &&
            (attachedImages.length > 0 ||
              markerChips.length > 0 ||
              pastedFold.chips.length > 0 ||
              fileFold.chips.length > 0) && (
              <SentAttachments
                item={item}
                session={sessionScope}
                images={attachedImages}
                markerChips={markerChips}
                pastedChips={pastedFold.chips}
                pastedRecords={pastedTokenRecords.filter((_, index) => pastedTexts[index] === undefined)}
                fileChips={fileFold.chips}
                menuProps={menuProps}
              />
            )}
          {menuElement}
          {(!user || tweaksFold.text || tweaksFold.lines.length > 0) && (
            // biome-ignore lint/a11y/noStaticElementInteractions: only suppresses native drag; the body is not an interactive control.
            <div className="message-body" onDragStart={(event) => event.preventDefault()}>
              {sent.quotes.map((quote, index) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: quotes are parsed from a sent message and never reorder.
                <blockquote key={`quote-${index}`} className="message-quote">
                  {quote}
                </blockquote>
              ))}
              {user &&
                Boolean(sent.rest) &&
                splitInlinePastes(sent.rest).map((part, index) =>
                  'paste' in part ? (
                    // biome-ignore lint/suspicious/noArrayIndexKey: parts are parsed from a sent message and never reorder.
                    <SentPasteBlock key={`paste-${index}`} text={pastedTexts[part.paste]} />
                  ) : (
                    // biome-ignore lint/suspicious/noArrayIndexKey: parts are parsed from a sent message and never reorder.
                    <p key={`text-${index}`}>
                      <SkillMentionText text={part.text.trim()} isSkill={(name) => appliedSkills.includes(name)} />
                    </p>
                  )
                )}
              {tweaksFold.lines.map((line, index) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: lines are parsed from a sent message and never reorder.
                <p key={`tweaks-${index}`} className="message-tweaks-line">
                  <SlidersHorizontal size={12} aria-hidden="true" /> {line}
                </p>
              ))}
              {!user && (
                // Only a settled reply's links can be downloaded by its row id.
                <MarkdownTranscriptItemContext.Provider value={streaming ? '' : String(item.id ?? '')}>
                  <MarkdownResponse
                    text={revealed.text}
                    rewrites={revealed.rewrites}
                    publishKey={revealKey}
                    // Ended, its text parses as final even while the row
                    // stays live for a parse to land or a fade to run.
                    streaming={streaming}
                    preparsedRoot={finalRoot}
                    fadeTimeline={fade.timeline}
                  />
                </MarkdownTranscriptItemContext.Provider>
              )}
            </div>
          )}
          {reactions.length > 0 && <MessageReactions reactions={reactions} />}
          {user && <AppliedSkills names={appliedSkills} />}
          {user && originalMissingNote ? (
            <small className="message-original-missing" role="status">
              {originalMissingNote}
            </small>
          ) : null}
          {user && (
            <div className="message-user-foot">
              <UserMessageActions item={item} copyText={userCopyText(sent, tweaksFold.lines, pastedTexts)} />
              {chatSentAt === null ? sentTime : null}
              <SteerStatus item={item} />
              {chatSentAt === null ? null : sentTime}
            </div>
          )}
          {showFooter && completion && !footerAfterCards && (
            <TranscriptResponseFooter
              item={item}
              completion={completion}
              completionActivityKey={completionActivityKey}
              copyText={responseCopyText}
              showTime={showTime}
              toolless={toolless}
            />
          )}
        </article>
        {announceSettled && !completion && (
          <p className="sr-only" role="status" aria-live="polite" aria-atomic="true">
            {t('Response complete.')}
          </p>
        )}
      </>
    );
  },
  (previous, next) =>
    transcriptItemsEqual(previous.item, next.item) &&
    transcriptItemsEqual(previous.completion, next.completion) &&
    previous.completionActivityKey === next.completionActivityKey &&
    previous.attachedUser === next.attachedUser &&
    previous.footerAfterCards === next.footerAfterCards &&
    previous.responseCopyText === next.responseCopyText &&
    previous.dayDividerAt === next.dayDividerAt &&
    previous.showTime === next.showTime &&
    previous.toolless === next.toolless &&
    previous.revealKey === next.revealKey &&
    previous.paced === next.paced &&
    previous.followed === next.followed &&
    previous.disclosureScope === next.disclosureScope
);
