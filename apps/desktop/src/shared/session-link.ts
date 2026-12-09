/** A session id as the core accepts one at its protocol boundary (mixdog-app-protocol
 *  validate/capability.rs): ASCII letters, digits, `_` and `-`, at most 256 characters. */
export const SESSION_ID_PATTERN = /^[A-Za-z0-9_-]+$/;
export const MAX_SESSION_ID_LENGTH = 256;

export const SESSION_LINK_SCHEME = 'mixdog';
const SESSION_LINK_PREFIX = `${SESSION_LINK_SCHEME}://session/`;

/** The link that opens `sessionId` in this PC's desktop app. */
export function sessionDeepLink(sessionId: string): string {
  return `${SESSION_LINK_PREFIX}${sessionId}`;
}

/** The session a `mixdog://session/<id>` link names, or null for anything else: another host, a
 *  second path segment, a query, a fragment, an encoded or out-of-charset id. Scheme and host
 *  compare case-insensitively, as URLs do; the id is taken exactly as written. */
export function sessionIdFromLink(value: unknown): string | null {
  if (typeof value !== 'string' || value.length > SESSION_LINK_PREFIX.length + MAX_SESSION_ID_LENGTH) return null;
  if (value.slice(0, SESSION_LINK_PREFIX.length).toLowerCase() !== SESSION_LINK_PREFIX) return null;
  const id = value.slice(SESSION_LINK_PREFIX.length);
  return SESSION_ID_PATTERN.test(id) ? id : null;
}

/** The session a launch's command line carries a link to (the OS passes the clicked link as an argument). */
export function sessionIdFromArgv(argv: readonly string[]): string | null {
  for (const arg of argv) {
    const id = sessionIdFromLink(arg);
    if (id) return id;
  }
  return null;
}
