// Work whose answer needs the phone's connection after the app left the screen, held from before its request exists: a
// connection suspended meanwhile carries that request only once the user is back. The renderer holds; the phone's
// connection (phone-boot.ts) decides how long a hold may keep it open.
let hold: ((over: AbortSignal) => void) | undefined;

export function provideConnectionHold(next: typeof hold): void {
  hold = next;
}

/** Holds the connection until the answered release; nothing to hold off the phone. */
export function holdsConnection(): () => void {
  const over = new AbortController();
  hold?.(over.signal);
  return () => over.abort();
}
