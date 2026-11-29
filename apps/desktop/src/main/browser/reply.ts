import type { WebContents } from 'electron';

import {
  type BrowserCommand,
  type BrowserCommandResult,
  type BrowserSnapshotResultOptions,
  EFFECT_REPORT_ACTIONS,
  normalizeBrowserAction,
} from './host-types';
import { browserDocumentChanged } from './documents';
import type { TrackedBrowserDownload } from './downloads';
import type { BrowserGuestStateStore } from './host-state';
import { type BrowserPostcondition, describeBrowserPostcondition } from './postcondition';
import type { BrowserRefSet } from './ref-recovery';
import { createRefRecovery, decorateRecovery, refRecoveryFor } from './reply-ref-recovery';
import { attachFrame, attachScreenshot } from './reply-screenshot';
import { awaitReplyReady, type ReplyWait } from './reply-wait';
import type { EncodedBrowserScreenshot } from './screenshot-image';
import { formatPageReport, formatSnapshot } from './snapshot-format';

export type { BrowserRefRecoveryContext } from './reply-ref-recovery';

type SnapshotPayload = Parameters<typeof formatSnapshot>[0];

export interface BrowserReplyHost {
  state: BrowserGuestStateStore;
  settleAfterAction(
    guest: WebContents,
    signal?: AbortSignal,
    until?: Promise<unknown>,
    options?: { background?: boolean; requireQuiet?: boolean; previousUrl?: string }
  ): Promise<unknown>;
  postconditionMatchesGuest(guest: WebContents, expected: BrowserPostcondition, signal?: AbortSignal): Promise<boolean>;
  captureSnapshotPayload(guest: WebContents, command: BrowserCommand, signal?: AbortSignal): Promise<SnapshotPayload>;
  captureScreenshot(
    guest: WebContents,
    background: boolean,
    options: { format?: unknown; quality?: unknown; fullPage?: unknown },
    signal?: AbortSignal
  ): Promise<EncodedBrowserScreenshot>;
  bindVisualGrounding(guest: WebContents, refSet: BrowserRefSet, capture: { width: number; height: number }): void;
  /** The owning session's download ledger, newest first. */
  downloadsForGuest(guest: WebContents): TrackedBrowserDownload[];
}

/** Downloads the caller has not heard about from this page yet. */
export function unreportedDownloads(downloads: TrackedBrowserDownload[], reportedAt: number): TrackedBrowserDownload[] {
  return downloads.filter((download) => download.startedAt > reportedAt || (download.completedAt ?? 0) > reportedAt);
}

export function createBrowserReply(host: BrowserReplyHost) {
  const { state, captureSnapshotPayload, downloadsForGuest } = host;
  // Downloads belong to the session, but each page keeps its own cursor, so a
  // second page would announce what a first one already reported. The state a
  // download was last reported in is remembered on the (shared) entry itself.
  const reportedDownloadStates = new WeakMap<TrackedBrowserDownload, string>();

  /** Downloads this reply should mention: new to the page and not yet
   *  reported, in their current state, by any page of the session. */
  function takeDownloads(guest: WebContents): TrackedBrowserDownload[] {
    const record = state.for(guest);
    const fresh = unreportedDownloads(downloadsForGuest(guest), record.downloadsReportedAt).filter(
      (download) => reportedDownloadStates.get(download) !== download.state
    );
    for (const download of fresh) reportedDownloadStates.set(download, download.state);
    record.downloadsReportedAt = Date.now();
    return fresh;
  }

  /** Format the page report, folding in downloads the session has not yet
   *  mentioned and marking them reported. */
  function reportSnapshotWithDownloads(
    guest: WebContents,
    payload: SnapshotPayload,
    briefAgainst?: BrowserRefSet
  ): { text: string; downloadsReported: boolean } {
    const downloads = takeDownloads(guest);
    return {
      text: state.redactText(guest, formatSnapshot(payload, state.for(guest), { downloads, briefAgainst })),
      downloadsReported: downloads.length > 0,
    };
  }

  function reportSnapshot(guest: WebContents, payload: SnapshotPayload, briefAgainst?: BrowserRefSet): string {
    return reportSnapshotWithDownloads(guest, payload, briefAgainst).text;
  }

  /** The same page report without a snapshot, for a reply that keeps the
   *  caller's refs: whatever is new since the last report, or nothing. */
  function reportPage(guest: WebContents): string {
    const downloads = takeDownloads(guest);
    return state.redactText(guest, formatPageReport(state.for(guest), { downloads }));
  }

  /** `dispatched` says whether this command's own gesture already reached the
   *  page. The same dialog means opposite things to a caller that never
   *  replays: the action ran (and likely opened it), or it was never sent. */
  function dialogResult(guest: WebContents, dispatched = true): BrowserCommandResult | null {
    const dialog = state.for(guest).pendingDialog;
    if (!dialog) return null;
    // Chromium supplies no text for a leave-confirmation and the choice is not
    // symmetric: accepting discards whatever the page has not saved.
    if (dialog.type === 'beforeunload') {
      return {
        outcome: 'blocked',
        text:
          'The page refused to be left: it guards unsaved work with a leave confirmation, which Chromium answers by ' +
          'itself, so the navigation was abandoned and the page stayed. handle_dialog has nothing left to answer.\n' +
          'Finish or discard what the page is holding — submit, reset, or clear the form — and navigate again; ' +
          'repeating the same navigation is refused the same way.',
      };
    }
    const ran = dispatched
      ? 'The action ran; do not repeat it. '
      : 'This action was not sent; after handle_dialog, repeat it only if it is still needed. ';
    return {
      outcome: 'blocked',
      text:
        `A ${dialog.type} dialog is blocking the page: ${JSON.stringify(state.redactText(guest, dialog.message))}\n` +
        `${ran}Call handle_dialog with accept:true or accept:false before continuing.`,
    };
  }

  function formatEvaluationValue(guest: WebContents, value: unknown, maxChars: number): string {
    let rendered: string;
    if (value === undefined) rendered = 'undefined';
    else if (typeof value === 'string') rendered = value;
    else {
      try {
        rendered = JSON.stringify(value, null, 2);
      } catch {
        rendered = String(value);
      }
      if (rendered === undefined) rendered = String(value);
    }
    const redacted = state.redactText(guest, rendered);
    if (redacted.length <= maxChars) return redacted;
    return `${redacted.slice(0, maxChars)}\n[truncated: ${redacted.length - maxChars} more characters]`;
  }

  /** What the reply says besides the snapshot: waits that completed, pages
   *  that opened, and a gesture the page visibly ignored. */
  function effectNotes(
    guest: WebContents,
    action: string,
    payload: SnapshotPayload,
    options: BrowserSnapshotResultOptions,
    wait: ReplyWait,
    downloadsReported: boolean
  ) {
    const { settleMs, expected, postconditionElapsed } = wait;
    const baseline = options.baseline;
    // A gesture the page ignored looks exactly like one that worked unless
    // the reply says so; repeating it would not help, a different target
    // might. Scroll is judged by position, everything else by the document.
    const reacted =
      options.settleAction && baseline && EFFECT_REPORT_ACTIONS.has(action)
        ? browserDocumentChanged(baseline.revision, state.peek(guest)?.refSet?.revision, {
            includeScroll: action === 'scroll',
          })
        : undefined;
    // A gesture that opened a page did something, even when this document is
    // untouched. Reporting that as "no observable change" sends the caller
    // looking for a covering element instead of the page that just opened.
    const openedPages = state.for(guest).openedPopups.splice(0);
    // A postcondition this action made true, or a download it started, is the
    // page reacting. Calling that "no observable change" would contradict the
    // same reply and send the caller hunting for an overlay that is not there.
    const proven = Boolean(expected) && wait.postconditionMatched === true && !options.preexistingPostcondition;
    const sideEffect = openedPages.length > 0 || downloadsReported;
    const unchanged = reacted === false && baseline?.url === payload.url && !sideEffect && !proven;
    return [
      settleMs && `Explicit settle completed after ${settleMs}ms.`,
      expected && options.preexistingPostcondition
        ? 'Postcondition was already true before this action, so it proves nothing about it; the action executed once. Verify with a condition only this action makes true.'
        : expected && `Postcondition met after ${postconditionElapsed}ms; action executed once.`,
      openedPages.length > 0 &&
        `Opened ${openedPages.map((name) => JSON.stringify(name)).join(', ')} as a new page; ` +
          'act on it with that tab name, or call list_tabs for its URL.',
      unchanged &&
        `No observable change: the document, URL, and control values are the same as before this ${action}. ` +
          "Do not repeat the same gesture; check the element's states or covering elements, or choose another target.",
    ].filter(Boolean);
  }

  function snapshotDetail(command: BrowserCommand, defaultBrief: boolean): 'none' | 'brief' | 'full' {
    if (command.snapshot === 'none' || command.snapshot === 'brief' || command.snapshot === 'full') {
      return command.snapshot;
    }
    if (command.brief === true) return 'brief';
    if (command.brief === false) return 'full';
    return defaultBrief ? 'brief' : 'full';
  }

  async function snapshotResult(
    guest: WebContents,
    command: BrowserCommand = { action: 'snapshot' },
    signal?: AbortSignal,
    options: BrowserSnapshotResultOptions = {}
  ): Promise<BrowserCommandResult> {
    const dialog = dialogResult(guest);
    if (dialog) return dialog;
    const wait = await awaitReplyReady(host, guest, command, options, signal);
    const action = normalizeBrowserAction(command);
    const detail = snapshotDetail(command, action === 'evaluate');
    const postconditionFailed = Boolean(wait.expected) && !wait.postconditionMatched;
    if (detail === 'none' && !postconditionFailed) {
      const openedPages = state.for(guest).openedPopups.splice(0);
      const notes = [
        wait.settleMs && `Explicit settle completed after ${wait.settleMs}ms.`,
        wait.expected && options.preexistingPostcondition
          ? 'Postcondition was already true before this action, so it proves nothing about it; the action executed once. Verify with a condition only this action makes true.'
          : wait.expected && `Postcondition met after ${wait.postconditionElapsed}ms; action executed once.`,
        openedPages.length > 0 &&
          `Opened ${openedPages.map((name) => JSON.stringify(name)).join(', ')} as a new page; ` +
            'act on it with that tab name, or call list_tabs for its URL.',
      ].filter(Boolean);
      const report = reportPage(guest);
      let text = [notes.join(' '), report].filter(Boolean).join('\n\n');
      if (!text && action && action !== 'wait' && action !== 'evaluate') {
        text = `Completed ${action}.`;
      }
      const result: BrowserCommandResult = {
        outcome: wait.expected && options.preexistingPostcondition ? 'inconclusive' : 'completed',
        text,
      };
      if (options.includeScreenshot || command.includeScreenshot === true) {
        await attachScreenshot(host, guest, command, result, options, signal);
      }
      return result;
    }
    const payload = await captureSnapshotPayload(guest, command, signal);
    const { text: snapshot, downloadsReported } = reportSnapshotWithDownloads(
      guest,
      payload,
      detail === 'brief' ? (options.reportBaseline ?? options.baseline) : undefined
    );
    if (wait.expected && !wait.postconditionMatched) {
      throw new Error(
        `Postcondition failed after ${wait.postconditionElapsed}ms; ` +
          `the ${action || 'browser'} action executed once and was not retried. ` +
          `Expected ${describeBrowserPostcondition(wait.expected)}.\n\n${snapshot}`
      );
    }
    const notes = effectNotes(guest, action, payload, options, wait, downloadsReported);
    const result: BrowserCommandResult = {
      outcome: wait.expected && options.preexistingPostcondition ? 'inconclusive' : 'completed',
      text: notes.length ? `${notes.join(' ')}\n\n${snapshot}` : snapshot,
    };
    if (options.includeScreenshot || command.includeScreenshot === true) {
      await attachScreenshot(host, guest, command, result, options, signal);
    }
    return result;
  }

  const recovery = createRefRecovery(host, { dialogResult, reportSnapshot });

  return {
    refRecoveryFor: (guest: WebContents) => refRecoveryFor(state, guest),
    attachFrame,
    dialogResult,
    formatEvaluationValue,
    reportPage,
    snapshotResult,
    withRefRecovery: recovery.withRefRecovery,
    decorateRecovery,
  };
}
