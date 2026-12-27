/** A page the setup tool asks an app to open for the person who has the conversation on screen. */
export interface SetupOpenRequest {
  id: string;
  sessionId: string;
  /** A setup `open` target. */
  target: string;
  /** This app does not show the conversation and leaves the request to another one. */
  decline(): void;
}

export const SETUP_HOST_REQUEST_METHOD = 'setup/hostRequest';

/** The page a `setup/hostRequest` asks to open; null for a status read. */
export function setupOpenRequestOf(
  params: unknown,
  notify: (method: string, params: { id: string }) => void
): SetupOpenRequest | null {
  const { id, open } = (params ?? {}) as { id?: unknown; open?: { threadId?: unknown; target?: unknown } };
  if (typeof id !== 'string' || typeof open?.threadId !== 'string' || typeof open.target !== 'string') return null;
  return {
    id,
    sessionId: open.threadId,
    target: open.target,
    decline: () => notify('setup/declined', { id }),
  };
}
