import type {
  DesktopCapabilityReadRequest,
  DesktopCapabilityReadResult,
  DesktopCapabilityRequest,
  DesktopApi,
  DesktopCapabilityResult,
  SessionSnapshot,
} from '../../shared/contract';
import type { DesktopHostExtras, DirectKey } from '../../shared/desktop-api-split.ts';

import { withSectionCapabilities } from '../../main/protocol/section-capability-lane.ts';
import { VALUE_ONLY_CAPABILITIES } from '../../shared/core-lanes/capability-route.ts';
import { withVoiceTakeId } from '../../shared/voice-take.ts';
import { sessionLanesOf } from './api-sessions.ts';
import { firstPcCoreOpen, windowOfReply } from './client.ts';
import type { DirectContext } from './context.ts';
import { withDirectErrors } from './errors.ts';

/** The host calls this API makes: what window.mixdogDesktopHost carries for the capabilities. */
export type CapabilitiesHost = Pick<
  DesktopHostExtras,
  'enableAllowAllActions' | 'observeSignIn' | 'invokePcQuotaCapability' | 'readPcQuotaCapabilities'
>;

export interface CapabilitiesApiOptions {
  /** The Electron host's side of the capabilities; defaults to window.mixdogDesktopHost. */
  host?: CapabilitiesHost;
  /** The shell snapshot held, which a capability answered from a section carries as the lane's own results carry theirs.
   *  Defaults to the snapshot of the last call this API answered with one; none until there is one. */
  snapshot?: () => SessionSnapshot;
}

/** The capabilities whose result the host's sign-in raise watches (sign-in-focus.ts). */
const SIGN_IN_CAPABILITIES: ReadonlySet<string> = new Set([
  'beginMcpOAuthLogin',
  'cancelMcpOAuthLogin',
  'getMcpOAuthLoginStatus',
]);
/** The shared Lead face: paired phones re-read it from the settings-changed event. */
const LEAD_FACE_CAPABILITIES: ReadonlySet<string> = new Set(['setLeadAppearance', 'setBotOrder']);

const turnsOnAllowAllActions = (capability: string, args: readonly unknown[] = []): boolean =>
  capability === 'setDeveloperOption' && args[0] === 'allowAllActions' && args[1] === true;

const abortError = (): DOMException => new DOMException('The operation was aborted.', 'AbortError');

const hostOfWindow = (): CapabilitiesHost | undefined =>
  (globalThis as { mixdogDesktopHost?: CapabilitiesHost }).mixdogDesktopHost;

/** `invoke` settled by `signal` as well: an abort runs `cancel` and rejects with an AbortError at once. */
function abortable<T>(invoke: () => Promise<T>, signal: AbortSignal, cancel: () => void): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const onAbort = (): void => {
      cancel();
      reject(abortError());
    };
    if (signal.aborted) {
      onAbort();
      return;
    }
    signal.addEventListener('abort', onAbort, { once: true });
    invoke().then(
      (value) => {
        signal.removeEventListener('abort', onAbort);
        resolve(value);
      },
      (reason) => {
        signal.removeEventListener('abort', onAbort);
        reject(reason);
      }
    );
  });
}
export function createCapabilitiesApi(
  ctx: DirectContext,
  options: CapabilitiesApiOptions = {}
): Pick<DesktopApi, DirectKey<'capabilities'>> {
  const { connection } = ctx;
  const hostBridge = (): CapabilitiesHost => {
    const host = options.host ?? hostOfWindow();
    if (!host) throw new Error('The desktop host bridge is not available.');
    return host;
  };
  let lastSnapshot: SessionSnapshot | undefined;
  const lane = withSectionCapabilities({
    // The window's one capability lane (api-sessions): one control thread per window, as main had one control session.
    lane: sessionLanesOf(ctx).capability,
    protocol: {
      call: (method, params) => connection.call(method, params),
      snapshot: () => connection.snapshot(),
      get status() {
        return connection.status;
      },
      // A section's change is a store change of type `section`; the caller reads the section again itself.
      watchSection: (section, listener) =>
        connection.onStoreChange((change) => {
          if (change.type === 'section' && change.section === section) listener(undefined);
        }),
    },
    snapshot: () => (options.snapshot ? options.snapshot() : (lastSnapshot as SessionSnapshot)),
  });
  // A server window's model calls run on this PC's sign-ins, so its provider quota is this PC's: the host answers it (narrowed
  // to the providers the server may use) and answers null for any call that is not. The window is a server window when
  // this PC's core names its socket `server:<connectionId>` (its primary socket goes to the server's core as `main`).
  const onServer = (): boolean => {
    const pc = ctx.pcClient();
    return pc ? windowOfReply(pc.server)?.role?.startsWith('server:') === true : false;
  };
  /** The PC client identifies the window's role; an early request waits for that client, not the server. */
  const whoseWindowKnown = async (): Promise<void> => {
    const opening = ctx.pcClient() ? null : firstPcCoreOpen();
    if (opening) await opening.catch(() => undefined);
  };
  const notifySettingsChanged = (): void => {
    void ctx.call('ui/settings/announce', { scope: 'desktop' }).catch(() => {});
  };

  return {
    invokeCapability<T = unknown>(
      request: DesktopCapabilityRequest,
      callOptions?: { signal?: AbortSignal }
    ): Promise<DesktopCapabilityResult<T>> {
      const signal = callOptions?.signal;
      const run = (async (): Promise<DesktopCapabilityResult<T>> => {
        if (signal?.aborted) throw abortError();
        const { capability, args, sessionId } = request;
        await whoseWindowKnown();
        if (signal?.aborted) throw abortError();
        if (onServer()) {
          const quota = (await hostBridge().invokePcQuotaCapability(request)) as DesktopCapabilityResult<T> | null;
          if (quota) return quota;
        }
        // Turning on "Allow all actions" is the person's, confirmed in the main process under the human-only lock; the
        // host writes it only once confirmed and answers the developer settings either way.
        if (turnsOnAllowAllActions(capability, args)) {
          return (await hostBridge().enableAllowAllActions()) as DesktopCapabilityResult<T>;
        }
        const prepared = capability === 'transcribeAudio' ? withVoiceTakeId(args) : { args };
        const callArgs = prepared.args;
        const takeId = prepared.takeId;
        const invoke = () =>
          VALUE_ONLY_CAPABILITIES.has(capability)
            ? (lane.invokeValue<T>(capability, callArgs, sessionId) as Promise<DesktopCapabilityResult<T>>)
            : lane.invoke<T>(capability, callArgs, sessionId);
        const result =
          capability === 'transcribeAudio' && signal
            ? await abortable(invoke, signal, () => {
                try {
                  connection.notify('voice/transcription/cancel', takeId ? { takeId } : {});
                } catch {
                  // Disconnected: closing the socket already cancels the server call.
                }
              })
            : await invoke();
        if (result?.snapshot !== undefined) lastSnapshot = result.snapshot;
        if (SIGN_IN_CAPABILITIES.has(capability)) {
          const host = options.host ?? hostOfWindow();
          host?.observeSignIn(capability, args ?? [], result?.value);
        }
        if (LEAD_FACE_CAPABILITIES.has(capability)) notifySettingsChanged();
        return result;
      })();
      return withDirectErrors(run);
    },
    readCapabilities(requests: DesktopCapabilityReadRequest[]): Promise<DesktopCapabilityReadResult[]> {
      return withDirectErrors(
        (async (): Promise<DesktopCapabilityReadResult[]> => {
          await whoseWindowKnown();
          if (!onServer()) return lane.read(requests);
          // Positional results: the PC answers its quota reads, null for the others, which the core answers.
          const pc = (await hostBridge().readPcQuotaCapabilities(requests)) as (DesktopCapabilityReadResult | null)[];
          const rest = requests.filter((_, index) => !pc[index]);
          const answered = rest.length > 0 ? await lane.read(rest) : [];
          let next = 0;
          return requests.map((_, index) => pc[index] ?? (answered[next++] as DesktopCapabilityReadResult));
        })()
      );
    },
  };
}
