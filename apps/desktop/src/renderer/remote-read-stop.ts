import { t } from './i18n';
import type { Call } from './remote-file-range';

/** The stop of a download the user cancelled, or of a page closed while it is read. */
export function previewCancelled(): Error {
  return new DOMException(t('Cancelled'), 'AbortError');
}

export function untilAborted<T>(work: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    const stop = (): void => reject(previewCancelled());
    work.then(resolve, reject).finally(() => signal.removeEventListener('abort', stop));
    if (signal.aborted) stop();
    else signal.addEventListener('abort', stop, { once: true });
  });
}

/** `call` as one whole-file download or one page's load sees it: once `signal` stops, nothing is asked for and what is still out
 *  leaves the call queue. */
export function downloadCall(call: Call, signal?: AbortSignal): Call {
  if (!signal) return call;
  return async <T>(method: string, params: unknown[] = []): Promise<T> => {
    if (signal.aborted) throw previewCancelled();
    return untilAborted(call<T>(method, params, signal), signal);
  };
}
