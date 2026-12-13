/** Recovery owns only the read-only preflight, never the gesture or its
 * verification. A stale result after input must not replay the operation. */
import { READ_REF_NODE_IDENTITY_FN } from '../approval-inspect';
import { throwIfBrowserCancelled } from '../settle';
import type { BrowserActionContext } from './types';

/** The node `ref` names is still the one the approval bound (`approvedKey`). */
export async function assertApprovedNode(
  { guest, signal, services }: BrowserActionContext,
  ref: string,
  approvedKey: string
): Promise<void> {
  const liveKey = await services.refActions.callRef<string>(guest, ref, READ_REF_NODE_IDENTITY_FN, [], signal);
  if (!liveKey || liveKey !== approvedKey) {
    throw new Error('Browser Use approval target changed; nothing was dispatched');
  }
}

export async function mutateRef<T>(
  context: BrowserActionContext,
  sourceRef: string,
  operation: (ref: string) => Promise<T>,
  editable = false
): Promise<T> {
  const { guest, command, signal, refRecovery, services, approvedElementKey } = context;
  const expectedKey =
    approvedElementKey && (!Array.isArray(command.fields) || !command.fields.length) ? approvedElementKey : undefined;
  const ref = await services.reply.withRefRecovery(
    guest,
    refRecovery,
    sourceRef,
    (candidate) => services.refActions.prepareRef(guest, candidate, signal, editable, expectedKey),
    signal
  );
  throwIfBrowserCancelled(signal);
  try {
    return await operation(ref);
  } catch (error) {
    services.state.invalidateInteraction(guest);
    throw new Error(
      `${error instanceof Error ? error.message : String(error)}; ` +
        'input may have executed and was not replayed; take a fresh snapshot before continuing'
    );
  }
}
