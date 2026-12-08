import type { ClientErrorDetail } from './api.ts';

let failureText: ((detail: ClientErrorDetail) => string | undefined) | undefined;

/** The sentence a person is shown for a failure, in the host's language: installed once per realm by the host that displays failures.
 *  `undefined` keeps the library's own message; without it a failure other than `rpc` and `requestTimeout` says its kind. */
export function setClientFailureText(text: (detail: ClientErrorDetail) => string | undefined): void {
  failureText = text;
}

export function formatClientFailureText(detail: ClientErrorDetail): string | undefined {
  return failureText?.(detail);
}
