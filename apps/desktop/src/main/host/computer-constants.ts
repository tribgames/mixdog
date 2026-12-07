/** What the client says when no desktop serves Computer Use (`computer-bridge/client.mjs` `BRIDGE_UNAVAILABLE_MESSAGE`). */
export const COMPUTER_UNAVAILABLE =
  'computer use is unavailable; open the Mixdog desktop app and enable Computer Use in settings';

/** The `host/computer/*` request methods served lazily via `./computer`. */
export const HOST_COMPUTER_HANDLER_METHODS: readonly string[] = [
  'host/computer/capture',
  'host/computer/displays',
  'host/computer/foregroundLease',
  'host/computer/internalWindows',
  'host/computer/pointerFeedback',
  'host/computer/cursorPrepare',
  'host/computer/appWindows',
  'host/computer/appInput',
  'host/computer/pixels',
];
