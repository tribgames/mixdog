/** A `mixdog://session/<id>` link clicked inside the app: `detail.sessionId` opens the way
 *  an OS-delivered link does (use-push-notification-navigation.ts). */
export const OPEN_SESSION_LINK_EVENT = 'mixdog:open-session-link';

export function followSessionLink(sessionId: string): void {
  window.dispatchEvent(new window.CustomEvent(OPEN_SESSION_LINK_EVENT, { detail: { sessionId } }));
}
