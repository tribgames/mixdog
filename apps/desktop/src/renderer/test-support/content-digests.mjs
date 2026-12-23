import { act } from 'react';

/** Follows the content digests Web Crypto works out off the main thread from here on, which a send with attachments waits
 *  for. The returned function resolves once each has ended and what waited on it has run and rendered. */
export function followContentDigests() {
  const { subtle } = globalThis.crypto;
  const digest = subtle.digest;
  const running = new Set();
  subtle.digest = (...args) => {
    const work = digest.apply(subtle, args);
    const ended = () => running.delete(work);
    running.add(work);
    work.then(ended, ended);
    return work;
  };
  return async () => {
    do {
      await act(async () => {
        await Promise.allSettled([...running]);
        await new Promise((resolve) => setImmediate(resolve));
      });
    } while (running.size);
  };
}
