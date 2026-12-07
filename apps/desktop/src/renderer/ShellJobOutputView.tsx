import { ArrowDown, ChevronLeft } from 'lucide-react';
import { type ComponentProps, useCallback, useEffect, useRef, useState } from 'react';
import { type JobRow, shellFinishedOk, type ShellStopState } from './background-jobs-model';
import { CONNECTION_REATTACHED_EVENT } from './desktop-connection';
import { t } from './i18n';
import { ShellRowButton } from './shell-job-controls';
import { copyTextToClipboard } from './text-format';
import { formatWorkElapsed } from './transcript-primitives';
import { uiTimeUnit } from './ui-format';

const POLL_WAIT_MS = 2_000;
const FAST_EMPTY_BACKOFF_MS = 50;
const COPY_FEEDBACK_MS = 1_500;
// Dispatched once a phone's or browser's remote leg is ready again.
const REMOTE_RECONNECTED_EVENT = 'mixdog:remote-reconnected';
const AT_END_TOLERANCE_PX = 4;
/** Matches `VIEWER_MEMORY_CAP` in `native/core/crates/mixdog-tools/src/exec/jobs.rs` (512 KiB UTF-8). */
const VIEWER_MEMORY_CAP_BYTES = 512 * 1024;

interface ViewerTextState {
  text: string;
  byteLen: number;
  newlines: number;
  lineCount: number;
}

export const EMPTY_VIEWER_TEXT: ViewerTextState = {
  text: '',
  byteLen: 0,
  newlines: 0,
  lineCount: 0,
};

function codePointUtf8Bytes(cp: number): number {
  if (cp <= 0x7f) return 1;
  if (cp <= 0x7ff) return 2;
  if (cp <= 0xffff) return 3;
  return 4;
}

function utf8ByteLength(value: string): number {
  let bytes = 0;
  for (let i = 0; i < value.length; ) {
    const cp = value.codePointAt(i) ?? 0;
    bytes += codePointUtf8Bytes(cp);
    i += cp > 0xffff ? 2 : 1;
  }
  return bytes;
}

function countNewlines(value: string): number {
  let count = 0;
  for (let i = 0; i < value.length; i += 1) {
    if (value.charCodeAt(i) === 10) count += 1;
  }
  return count;
}

function computeLineCount(text: string, newlines: number): number {
  if (!text) return 0;
  return newlines + (text.endsWith('\n') ? 0 : 1);
}

/** Appends or replaces viewer output while folding lone `\r` onto the current line,
 *  maintaining line counts incrementally, and trimming older head lines at `capBytes` UTF-8. */
export function appendViewerText(
  state: ViewerTextState,
  chunk: string,
  reset: boolean,
  capBytes = VIEWER_MEMORY_CAP_BYTES
): ViewerTextState {
  const base = reset ? EMPTY_VIEWER_TEXT : state;
  const normalized = chunk.includes('\r\n') ? chunk.replaceAll('\r\n', '\n') : chunk;
  if (!normalized) {
    return reset ? EMPTY_VIEWER_TEXT : state;
  }

  let text = base.text;
  let byteLen = base.byteLen;
  let newlines = base.newlines;

  if (!normalized.includes('\r')) {
    text += normalized;
    byteLen += utf8ByteLength(normalized);
    newlines += countNewlines(normalized);
  } else {
    const segments = normalized.split('\r');
    const first = segments[0];
    if (first) {
      text += first;
      byteLen += utf8ByteLength(first);
      newlines += countNewlines(first);
    }
    for (let i = 1; i < segments.length; i += 1) {
      const keepLen = text.lastIndexOf('\n') + 1;
      if (keepLen < text.length) {
        byteLen -= utf8ByteLength(text.slice(keepLen));
        text = text.slice(0, keepLen);
      }
      const next = segments[i];
      if (next) {
        text += next;
        byteLen += utf8ByteLength(next);
        newlines += countNewlines(next);
      }
    }
  }

  if (byteLen > capBytes && capBytes > 0) {
    const excess = byteLen - capBytes;
    let cutIndex = 0;
    let droppedBytes = 0;
    while (cutIndex < text.length && droppedBytes < excess) {
      const cp = text.codePointAt(cutIndex) ?? 0;
      droppedBytes += codePointUtf8Bytes(cp);
      cutIndex += cp > 0xffff ? 2 : 1;
    }
    const nl = text.indexOf('\n', cutIndex);
    if (nl !== -1 && nl + 1 < text.length) {
      cutIndex = nl + 1;
    }
    const dropped = text.slice(0, cutIndex);
    text = text.slice(cutIndex);
    byteLen -= utf8ByteLength(dropped);
    newlines -= countNewlines(dropped);
  }

  return {
    text,
    byteLen,
    newlines,
    lineCount: computeLineCount(text, newlines),
  };
}

export function countOutputLines(text: string): number {
  return computeLineCount(text, countNewlines(text));
}

export function formatShellOutputState(row: Pick<JobRow, 'status' | 'exitCode'>): {
  state: 'done' | 'cancelled' | 'failed';
  label: string;
} {
  if (row.status === 'cancelled') return { state: 'cancelled', label: t('Island: Stopped') };
  const hasCode = typeof row.exitCode === 'number' && Number.isInteger(row.exitCode);
  if (shellFinishedOk(row)) {
    return {
      state: 'done',
      label: hasCode ? t('Island: Exited {{code}}', { code: row.exitCode }) : t('Island: Exited'),
    };
  }
  return {
    state: 'failed',
    label: hasCode ? t('Island: Failed {{code}}', { code: row.exitCode }) : t('Failed'),
  };
}

/** What the log says while it holds no text. */
function outputEmptyMessage(read: { failed: boolean; loaded: boolean; found: boolean; running: boolean }): string {
  if (read.failed) return t("Couldn't load output.");
  if (!read.loaded) return '';
  if (!read.found) return t('Output is no longer available.');
  return read.running ? '' : t('No output');
}

function isAtEnd(el: HTMLElement): boolean {
  return el.scrollTop + el.clientHeight >= el.scrollHeight - AT_END_TOLERANCE_PX;
}

interface ShellJobOutputViewProps {
  sessionId: string;
  row: JobRow;
  clock: number;
  stop: ShellStopState;
  releasing: boolean;
  onBack(): void;
  onStop: ComponentProps<typeof ShellRowButton>['onStop'];
  onDismiss(row: JobRow): void;
}

export function ShellJobOutputView({
  sessionId,
  row,
  clock,
  stop,
  releasing,
  onBack,
  onStop,
  onDismiss,
}: ShellJobOutputViewProps) {
  const taskId = row.taskId ?? '';
  const [viewer, setViewer] = useState<ViewerTextState>(EMPTY_VIEWER_TEXT);
  const [running, setRunning] = useState(!row.finished);
  const [status, setStatus] = useState(row.status ?? (row.finished ? 'completed' : 'running'));
  const [exitCode, setExitCode] = useState<number | null>(row.exitCode ?? null);
  const [found, setFound] = useState(true);
  const [loaded, setLoaded] = useState(false);
  const [failed, setFailed] = useState(false);
  const [showJump, setShowJump] = useState(false);
  const [copied, setCopied] = useState(false);

  const pinnedRef = useRef(true);
  const preRef = useRef<HTMLPreElement>(null);
  const backRef = useRef<HTMLButtonElement>(null);
  const rowRef = useRef(row);
  rowRef.current = row;
  const resumeRef = useRef<() => void>(() => {});

  useEffect(() => {
    backRef.current?.focus();
  }, []);

  useEffect(() => {
    if (row.finished) {
      setRunning(false);
      if (row.status) setStatus(row.status);
      if (typeof row.exitCode === 'number') setExitCode(row.exitCode);
    }
  }, [row.finished, row.status, row.exitCode]);

  useEffect(() => {
    let cancelled = false;
    const initial = rowRef.current;
    pinnedRef.current = true;
    setViewer(EMPTY_VIEWER_TEXT);
    setRunning(!initial.finished);
    setStatus(initial.status ?? (initial.finished ? 'completed' : 'running'));
    setExitCode(initial.exitCode ?? null);
    setFound(true);
    setLoaded(false);
    setFailed(false);
    setShowJump(false);

    const readOutput = window.mixdogDesktop?.readShellJobOutput;
    if (!sessionId || !taskId || typeof readOutput !== 'function') {
      setLoaded(true);
      setFound(false);
      return undefined;
    }

    // Ends on the link's recovery, on Retry (a failure with the link up has no recovery), or on unmount.
    const connectionRecovered = () =>
      new Promise<void>((resolve) => {
        const done = () => {
          window.removeEventListener(REMOTE_RECONNECTED_EVENT, done);
          window.removeEventListener(CONNECTION_REATTACHED_EVENT, done);
          resumeRef.current = () => {};
          resolve();
        };
        resumeRef.current = done;
        window.addEventListener(REMOTE_RECONNECTED_EVENT, done);
        window.addEventListener(CONNECTION_REATTACHED_EVENT, done);
      });

    const run = async () => {
      let offset = 0;
      let first = true;
      while (!cancelled) {
        const startedAt = Date.now();
        let chunk: Awaited<ReturnType<typeof readOutput>> | null;
        try {
          chunk = await readOutput(sessionId, taskId, offset, first ? 0 : POLL_WAIT_MS);
        } catch {
          chunk = null;
        }
        if (cancelled) return;
        if (!chunk || chunk.error) {
          // A failed read says nothing about the job: the view waits for the link to come back and reads on.
          setFailed(true);
          setLoaded(true);
          await connectionRecovered();
          continue;
        }
        first = false;
        setFailed(false);
        if (!chunk.found) {
          setFound(false);
          setRunning(false);
          setLoaded(true);
          return;
        }
        setFound(true);
        setLoaded(true);
        setRunning(chunk.running);
        if (chunk.status) setStatus(chunk.status);
        if (chunk.exitCode !== undefined) setExitCode(chunk.exitCode);
        if (chunk.truncated || offset === 0) {
          setViewer((current) => appendViewerText(current, chunk.text, true));
        } else if (chunk.text) {
          setViewer((current) => appendViewerText(current, chunk.text, false));
        }
        const advanced = chunk.nextOffset > offset || chunk.truncated || chunk.text.length > 0;
        offset = chunk.nextOffset;
        if (!chunk.running) return;
        if (!advanced && Date.now() - startedAt < FAST_EMPTY_BACKOFF_MS) {
          await new Promise<void>((resolve) => {
            window.setTimeout(resolve, FAST_EMPTY_BACKOFF_MS);
          });
        }
      }
    };
    void run();
    return () => {
      cancelled = true;
      resumeRef.current();
    };
  }, [sessionId, taskId]);

  const text = viewer.text;
  const lineCount = viewer.lineCount;

  // Keep the log pinned to the bottom while following live output.
  // biome-ignore lint/correctness/useExhaustiveDependencies: text is the scroll trigger
  useEffect(() => {
    const el = preRef.current;
    if (!el) return;
    if (pinnedRef.current) {
      el.scrollTop = el.scrollHeight;
      setShowJump(false);
    } else if (el.scrollHeight > el.clientHeight + AT_END_TOLERANCE_PX) {
      setShowJump(true);
    }
  }, [text]);

  useEffect(() => {
    if (!copied) return undefined;
    const timer = window.setTimeout(() => setCopied(false), COPY_FEEDBACK_MS);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const handleScroll = useCallback(() => {
    const el = preRef.current;
    if (!el) return;
    const atEnd = isAtEnd(el);
    pinnedRef.current = atEnd;
    setShowJump(!atEnd && el.scrollHeight > el.clientHeight + AT_END_TOLERANCE_PX);
  }, []);

  const jumpToLatest = useCallback(() => {
    const el = preRef.current;
    pinnedRef.current = true;
    setShowJump(false);
    if (el) {
      el.scrollTop = el.scrollHeight;
      el.focus();
    }
  }, []);

  const copyOutput = useCallback(() => {
    if (!text) return;
    void copyTextToClipboard(text).then(
      () => setCopied(true),
      () => setCopied(false)
    );
  }, [text]);

  const isRunning = running && !row.finished;
  const zero = uiTimeUnit(0, 'second');
  const elapsed = row.startedAt > 0 ? formatWorkElapsed(clock - row.startedAt) || zero : zero;
  const effectiveRow: JobRow = {
    ...row,
    finished: !isRunning,
    status,
    exitCode,
  };
  const terminal = !isRunning ? formatShellOutputState({ status, exitCode }) : null;
  const emptyMessage = outputEmptyMessage({ failed, loaded, found, running: isRunning });

  return (
    <div className="composer-island-output">
      <div className="composer-island-phead composer-island-output-head">
        <button
          ref={backRef}
          type="button"
          className="composer-island-close composer-island-output-back"
          data-back=""
          aria-label={t('Back')}
          title={t('Back')}
          onClick={onBack}
        >
          <ChevronLeft size={16} aria-hidden="true" />
        </button>
        <span className="composer-island-output-cmd" title={row.cwd ? `${row.label}\n${row.cwd}` : row.label}>
          {row.label}
        </span>
        {terminal ? (
          <span className="agent-activity-elapsed composer-island-output-state" data-state={terminal.state}>
            {terminal.label}
          </span>
        ) : (
          <>
            <time
              className="agent-activity-elapsed composer-island-output-state"
              data-state="running"
              title={t('Island: Running')}
            >
              {elapsed}
            </time>
            <span className="composer-island-row-actions">
              <ShellRowButton
                row={effectiveRow}
                stop={stop}
                releasing={releasing}
                onStop={onStop}
                onDismiss={onDismiss}
              />
            </span>
          </>
        )}
      </div>
      <div className="composer-island-output-wrap">
        <pre
          ref={preRef}
          className="composer-island-output-log"
          data-empty={!text && emptyMessage ? 'true' : undefined}
          role="log"
          tabIndex={-1}
          aria-label={t('Output')}
          onScroll={handleScroll}
        >
          {text || emptyMessage}
        </pre>
      </div>
      <div className="composer-island-panel-foot composer-island-output-foot">
        <span className="composer-island-output-meta">
          {lineCount > 0
            ? t('{{count}} lines', { count: lineCount })
            : emptyMessage || t('{{count}} lines', { count: 0 })}
        </span>
        <div className="composer-island-panel-foot-end">
          {failed && (
            <button
              type="button"
              className="composer-island-button composer-island-output-retry"
              onClick={() => resumeRef.current()}
            >
              {t('Retry')}
            </button>
          )}
          <button
            type="button"
            className="composer-island-button composer-island-output-jump"
            hidden={!showJump}
            onClick={jumpToLatest}
          >
            <ArrowDown size={14} aria-hidden="true" />
            <span>{t('Jump to latest')}</span>
          </button>
          <button
            type="button"
            className="composer-island-button composer-island-output-copy"
            disabled={!text}
            onClick={copyOutput}
          >
            {copied ? t('Copied') : t('Copy')}
          </button>
        </div>
      </div>
    </div>
  );
}
