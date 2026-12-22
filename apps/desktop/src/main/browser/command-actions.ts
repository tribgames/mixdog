/** Which browser actions a command may name, by where it came from (the core's `browser_action.rs` has the same tables). */
import { BROWSER_ACTIONS } from '../../shared/core-src/runtime/browser-bridge/browser-action-contract.mjs';

/** What the core of this PC alone may ask, on a command it marked `internal`: their answers carry stored
 *  passwords and page facts. An action that is not listed is refused. */
export const INTERNAL_BROWSER_ACTIONS: readonly string[] = [
  'begin_turn',
  'finish_turn',
  'secret_bind',
  'login_accounts',
  'page_url',
  'page_card',
  'secret_precheck',
  'secret_fill',
  'saved_login_admit',
  'saved_login_value',
  'saved_login_release',
];

/** A loopback client marks its turns itself; every other action it names is the tool's. */
const LOOPBACK_TURN_ACTIONS: readonly string[] = ['begin_turn', 'finish_turn'];

export const unknownBrowserAction = (action: unknown): Error =>
  new Error(`unknown browser action ${JSON.stringify(String(action ?? ''))}`);

/** Throws unless a client of the loopback bridge may name the command's action. */
export function assertLoopbackAction(command: { action?: unknown }): void {
  const named = String(command.action ?? '');
  if (LOOPBACK_TURN_ACTIONS.includes(named)) return;
  if (!BROWSER_ACTIONS.includes(named.trim().toLowerCase())) throw unknownBrowserAction(named);
}
