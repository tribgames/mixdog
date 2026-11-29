import { isRemoteCallTimeoutError } from './remote-call-deadline';
import { remoteConnectionInterruptedError } from './remote-connection-state';
import { liveClock, type SendAttempt, type SendLink } from './remote-shim-call-watch';

/** Only new-task requests with a stable, durable creation receipt may be
 * replayed here. Arbitrary mutations must never inherit this retry policy.
 * With `link`, every attempt is bound to it (`SendAttempt`: not sent once the send ended), and a send whose link ended fails at
 * once: its answer can no longer come. Unless `untimed` (a room's message), the budget also counts only the time the page is in
 * front -- once a mutation of the send was written, only the time its link is live -- and a retry waits until the link is live.
 * `recover` is told when the send has ended. */
export async function recoverableCreation<T>(
  submit: (attempt?: SendAttempt) => Promise<T>,
  recover: (ended: AbortSignal) => Promise<void>,
  options: { budgetMs?: number; now?: () => number; link?: SendLink; untimed?: boolean } = {}
): Promise<T> {
  const { link } = options;
  const timed = options.untimed ? undefined : link;
  // A written mutation may be the core's already: a link that stays down must not time it out and put its prompt back.
  let written = false;
  let recount = (): void => undefined;
  const clock = timed
    ? liveClock(
        () => (written ? timed.live() : timed.present()),
        (listener) => {
          recount = listener;
          return timed.onChange(listener);
        }
      )
    : undefined;
  const now = clock?.now ?? options.now ?? Date.now;
  const budget = options.budgetMs ?? 120_000;
  const deadline = now() + budget;
  let expired = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let unfollow: (() => void) | undefined;
  const ending = new AbortController();
  const attempt: SendAttempt | undefined = link && {
    ...(timed ? { link: timed } : {}),
    withdrawn: () => expired || ending.signal.aborted || link.ended(),
    over: ending.signal,
    written: () => {
      written = true;
      recount();
    },
  };
  const interrupted = (error: unknown) => {
    const failure = error as { code?: string };
    return failure?.code === 'MIXDOG_REMOTE_CONNECTION_INTERRUPTED' || isRemoteCallTimeoutError(error);
  };
  const timeout = new Promise<never>((_resolve, reject) => {
    const expire = (): void => {
      expired = true;
      reject(new Error('New task acknowledgement timed out. Your message is retained for retry.'));
    };
    if (clock) clock.setTimeout(expire, budget);
    else timer = setTimeout(expire, budget);
    unfollow = link?.onChange(() => {
      if (!link.ended()) return;
      expired = true;
      reject(remoteConnectionInterruptedError());
    });
  });
  // A retry goes out only once its answer could be received: none is sent while the page is away or its link down, and none once
  // the send has ended.
  const linked = (sendLink: SendLink): Promise<void> =>
    new Promise((resolve) => {
      if (sendLink.live() || sendLink.ended() || ending.signal.aborted) return resolve();
      const done = (): void => {
        off();
        ending.signal.removeEventListener('abort', done);
        resolve();
      };
      const off = sendLink.onChange(() => {
        if (sendLink.live() || sendLink.ended()) done();
      });
      ending.signal.addEventListener('abort', done);
    });
  const run = async (): Promise<T> => {
    for (let retry = false; ; retry = true) {
      if (retry && timed) await linked(timed);
      if (expired || link?.ended()) throw new Error('New task recovery expired.');
      try {
        return await submit(attempt);
      } catch (error) {
        if (!interrupted(error) || now() >= deadline) throw error;
        try {
          await recover(ending.signal);
        } catch (recoveryError) {
          if (!interrupted(recoveryError)) throw recoveryError;
          await new Promise<void>((resolve) => setTimeout(resolve, 250));
        }
      }
    }
  };
  try {
    return await Promise.race([run(), timeout]);
  } finally {
    clearTimeout(timer);
    clock?.stop();
    unfollow?.();
    ending.abort();
  }
}
