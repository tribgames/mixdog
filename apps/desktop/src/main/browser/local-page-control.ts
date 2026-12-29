import { browserInputImmediate, browserInputPresentation } from '../../shared/browser-input-policy';
import type { DesktopBrowserPageControl, DesktopBrowserTabControlResult } from '../../shared/contract';
import { type Leases, userInputReason } from '../host/browser-engine/lease';
import type { createBrowserGuestCdp } from './cdp';
import { COMMAND_TIMEOUT_MS } from './host-types';
import type { createBrowserCommandQueue } from './command-queue';
import { browserLoadId, type BrowserGuestStateStore } from './host-state';
import { browserLocalInputOptions } from './host-policy';
import type { createBrowserPageSurface } from './page-surface';
import { type BrowserSessionRegistry, browserSessionId } from './session-registry';
import { isSessionTabControl } from './tabs-close-result';
import type { WebContents } from 'electron';

type CommandQueue = ReturnType<typeof createBrowserCommandQueue>;

export function createBrowserLocalPageControl(options: {
  currentGuest: BrowserSessionRegistry['currentGuest'];
  /** The session of a viewer: the session's panel, or a part of it in a window of its own (part-views). */
  sessionOf?: (viewer: string) => string;
  state: BrowserGuestStateStore;
  retainGuest: (guest: WebContents) => void;
  /** The page's sound is the person's from now on (page-power). */
  personActs?: (guest: WebContents, opens: boolean) => void;
  queue: Pick<CommandQueue, 'executeLocal' | 'interruptForLocal' | 'holdLocal'>;
  control: ReturnType<typeof createBrowserPageSurface>['control'];
  bounded: ReturnType<typeof createBrowserGuestCdp>['bounded'];
  /** Present when the core drives the browser through the engine lane: the person's input is then served by the
   *  page lease (host/browser-engine/lease.ts), not the session's command queue. */
  engine?: { isEngineMode(): boolean; leases: Leases };
}) {
  const { state, queue, control } = options;
  return (sessionId: string, input: DesktopBrowserPageControl): Promise<DesktopBrowserTabControlResult | void> => {
    const owner = browserSessionId(sessionId);
    // Showing a tab without picking it ("브라우저 · 보기", a pane following the
    // agent) needs no page of the pane's: it neither creates one, keeps one
    // for the user, nor stops the agent. A tab no longer open says so.
    if (input.type === 'select-tab' && input.follow) return control(owner, input);
    // Validate ownership before allowing an input to cancel this session's
    // automation. A stale frame must not take over a different document.
    const guest = options.currentGuest(owner);
    if (
      !guest ||
      guest.isDestroyed() ||
      (!isSessionTabControl(input) && input.documentId !== browserLoadId(state, guest))
    ) {
      return Promise.reject(new Error('Browser page changed; input was not sent.'));
    }
    // A selected support tab keeps its own queue. Local takeover must
    // cancel the agent using that page, not the session's primary page.
    const engine = options.engine?.isEngineMode() ? options.engine.leases : undefined;
    const pageId = state.pageId(guest);
    const command = { action: 'remote_control', session_id: options.sessionOf?.(owner) ?? owner, tab: pageId };
    const hover = input.type === 'pointer' && input.phase === 'mouseMoved' && input.buttons === 0;
    if (input.type !== 'resize' && !hover) options.retainGuest(guest);
    const looks = hover || input.type === 'wheel' || browserInputPresentation(input);
    if (!looks && !isSessionTabControl(input)) {
      state.personActed(guest);
      // A phone's answer to a dialog comes this way too, and an answer plays nothing by itself.
      if (input.type !== 'answer-dialog') options.personActs?.(guest, input.type === 'navigate');
    }
    if (browserInputImmediate(input)) {
      if (input.type === 'answer-dialog' || input.type === 'choose-files') {
        const release = engine ? engine.hold(pageId, userInputReason(input)) : queue.holdLocal(command);
        // Human file selection has no tool-command deadline. The exact
        // document/prompt is revalidated after the native picker returns.
        return control(owner, input).finally(release);
      }
      if (!browserInputPresentation(input)) {
        if (engine) engine.onUserInput(pageId, userInputReason(input));
        else queue.interruptForLocal(command);
      }
      const signal = AbortSignal.timeout(COMMAND_TIMEOUT_MS);
      return options.bounded(control(owner, input, signal), COMMAND_TIMEOUT_MS, 'Browser recovery control', signal);
    }
    // Dispatch itself remains bounded.
    if (engine) {
      return engine.executeLocal(pageId, (signal) => control(owner, input, signal), {
        ...browserLocalInputOptions(input),
        reason: userInputReason(input),
      });
    }
    return queue.executeLocal(command, (signal) => control(owner, input, signal), browserLocalInputOptions(input));
  };
}
