import type { WebContents } from 'electron';

import type { BrowserCommandResult } from './host-types';
import { type BrowserRefSet, isBrowserStaleRefError, recoverBrowserRef } from './ref-recovery';
import type { BrowserReplyHost } from './reply';
import type { formatSnapshot } from './snapshot-format';

/** Refs a command may address, and which of them were transparently swapped
 *  for a fresh equivalent before dispatch. */
export interface BrowserRefRecoveryContext {
  source?: BrowserRefSet;
  replacements: Map<string, string>;
  attempted: Set<string>;
  notes: string[];
  /** Snapshot-free targets the host resolved to refs for this command. */
  resolvedTargets: string[];
}

type RefRecoveryHost = Pick<BrowserReplyHost, 'state' | 'captureSnapshotPayload'>;

interface RefRecoveryReplies {
  dialogResult(guest: WebContents, dispatched?: boolean): BrowserCommandResult | null;
  reportSnapshot(
    guest: WebContents,
    payload: Parameters<typeof formatSnapshot>[0],
    briefAgainst?: BrowserRefSet
  ): string;
}

export function refRecoveryFor(state: BrowserReplyHost['state'], guest: WebContents): BrowserRefRecoveryContext {
  return {
    source: state.peek(guest)?.refSet,
    replacements: new Map(),
    attempted: new Set(),
    notes: [],
    resolvedTargets: [],
  };
}

export function decorateRecovery(
  result: BrowserCommandResult,
  context: BrowserRefRecoveryContext
): BrowserCommandResult {
  const prefix = [
    context.resolvedTargets.length && `Target resolved before input dispatch: ${context.resolvedTargets.join(', ')}`,
    context.notes.length &&
      `Automatic ref recovery before input dispatch (no action replay): ${context.notes.join(', ')}`,
  ].filter(Boolean);
  if (!prefix.length) return result;
  return {
    ...result,
    text: `${prefix.join('\n')}\n\n${result.text}`,
  };
}

/** Thrown when automatic stale-ref recovery stops definitively (navigation,
 *  blocking dialog, ambiguity, or missing target) rather than an ordinary read error. */
export class RefRecoveryStopError extends Error {}

export function createRefRecovery(host: RefRecoveryHost, replies: RefRecoveryReplies) {
  const { state, captureSnapshotPayload } = host;

  /** Recover a ref for a read-only operation or input preflight. Mutations and
   *  their post-dispatch verification must execute outside this callback. */
  async function withRefRecovery<T>(
    guest: WebContents,
    context: BrowserRefRecoveryContext,
    sourceRef: string,
    operation: (ref: string) => Promise<T>,
    signal?: AbortSignal
  ): Promise<T> {
    const source = context.source?.refs.get(sourceRef);
    if (!source) {
      throw new Error(`ref ${sourceRef} is not from the latest snapshot; take a fresh snapshot first`);
    }
    const effectiveRef = context.replacements.get(sourceRef) || sourceRef;
    try {
      return await operation(effectiveRef);
    } catch (error) {
      if (!isBrowserStaleRefError(error) || context.attempted.has(sourceRef)) throw error;
      context.attempted.add(sourceRef);
      if (guest.getURL() !== source.url) {
        throw new RefRecoveryStopError(
          `ref ${sourceRef} became stale after navigation; automatic recovery will not cross URLs`
        );
      }
      // Recovery runs before the gesture is dispatched.
      const dialog = replies.dialogResult(guest, false);
      if (dialog) throw new RefRecoveryStopError(dialog.text);
      const freshPayload = await captureSnapshotPayload(guest, { action: 'snapshot', maxElements: 500 }, signal);
      const fresh = state.peek(guest)?.refSet;
      if (!fresh) throw error;
      const origin = context.source;
      context.replacements.clear();
      const candidates: Array<[string, string]> = [];
      const targetCounts = new Map<string, number>();
      for (const [originalRef, fingerprint] of origin?.refs || []) {
        const recovered = recoverBrowserRef(fingerprint, fresh, origin);
        if (recovered.ref) {
          targetCounts.set(recovered.ref, (targetCounts.get(recovered.ref) || 0) + 1);
          candidates.push([originalRef, recovered.ref]);
        }
      }
      for (const [originalRef, targetRef] of candidates) {
        if (targetCounts.get(targetRef) === 1) {
          context.replacements.set(originalRef, targetRef);
        }
      }
      const recovered = recoverBrowserRef(source, fresh, origin);
      if (!recovered.ref) {
        throw new RefRecoveryStopError(
          `ref ${sourceRef} became stale; automatic recovery stopped because ${recovered.reason}.\n\n` +
            replies.reportSnapshot(guest, freshPayload)
        );
      }
      if (context.replacements.get(sourceRef) !== recovered.ref) {
        throw new RefRecoveryStopError(
          `ref ${sourceRef} became stale; automatic recovery stopped because multiple original refs mapped to the same fresh element.\n\n` +
            replies.reportSnapshot(guest, freshPayload)
        );
      }
      context.notes.push(`${sourceRef} -> ${recovered.ref}`);
      return await operation(recovered.ref);
    }
  }

  return { withRefRecovery };
}
