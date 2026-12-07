import { secretInputs } from './secret-input';

let endBrowserApproval: ((sessionId: string) => void) | null = null;

/** Registers the browser approval session ender once `browser/approval-dialog` loads. */
export function registerBrowserApprovalSessionEnder(ender: (sessionId: string) => void): void {
  endBrowserApproval = ender;
}

/** What a deleted session was trusted with ends with it: its filled secrets, saved-login guards and "allow for this session" grants. */
export function endSessionRuntime(sessionId: string): void {
  secretInputs.forget(sessionId);
  endBrowserApproval?.(sessionId);
}
