/**
 * The takeover feed of the core (protocol connection events), as the state updates the window process acts on
 * (takeover-state.ts). The core owns a takeover card as a server request: `serverRequest` with `kind: 'takeover'`
 * starts it for the session (`threadId`) that asked, and `serverRequest/resolved` ends exactly that request however it
 * was settled - answered on any client, withdrawn or timed out. The 15-minute limit is the card's own deadline in the
 * core (`expiresAt`), so nothing in this process times a takeover out.
 *
 * A session hands its browser over once at a time: of several open takeovers the oldest is its current one, as in the
 * core and on the card, and the next one starts when that ends.
 */
import type { ConnectionClientEvent } from './protocol/connection';
import type { CoreHeldTakeover } from './takeover-gate';
import type { TakeoverStateUpdate } from './takeover-state';

interface OpenTakeover {
  requestId: string;
  sessionId: string;
  /** The card's id, which every client names the takeover by (room_approval.rs `card_id`). */
  id: string;
  order: number;
  takeover: Record<string, unknown> | null;
}

const recordOf = (value: unknown): Record<string, unknown> | null =>
  value && typeof value === 'object' ? (value as Record<string, unknown>) : null;

/** A page binding a card fills by (browser/host-agent.ts handoffPageFacts). `afterDone`: its value is filled once the card was
 *  answered, and that fill drops the binding. */
interface CardBinding {
  bindingId: string;
  afterDone: boolean;
}

function bindingsOf(params: Record<string, unknown>): CardBinding[] {
  const takeover = recordOf(params.takeover);
  const ids =
    params.kind === 'secret'
      ? [{ id: recordOf(params.secret)?.requestId, afterDone: true }]
      : [
          { id: takeover?.fillId, afterDone: false },
          { id: recordOf(takeover?.value)?.requestId, afterDone: true },
        ];
  return ids.flatMap(({ id, afterDone }) => (typeof id === 'string' && id ? [{ bindingId: id, afterDone }] : []));
}

export function createTakeoverFeed(
  deliver: (update: TakeoverStateUpdate) => void,
  /** The card that could fill by this binding is gone. */
  cardClosed: (bindingId: string) => void = () => undefined
) {
  /** By request id, in the order they were asked. */
  const open = new Map<string, OpenTakeover>();
  /** By request id: the open cards that fill a page. */
  const cards = new Map<string, CardBinding[]>();
  /** session -> the request whose takeover it has now. */
  const current = new Map<string, string>();
  let asked = 0;

  function oldest(sessionId: string): OpenTakeover | undefined {
    let first: OpenTakeover | undefined;
    for (const entry of open.values()) {
      if (entry.sessionId === sessionId && (!first || entry.order < first.order)) first = entry;
    }
    return first;
  }

  /** Makes the session's oldest open takeover its current one; `ended` is the current one that just ended. */
  function settle(sessionId: string, ended?: { id: string; done: boolean }): void {
    if (!ended && current.has(sessionId)) return;
    const next = oldest(sessionId);
    if (next) current.set(sessionId, next.requestId);
    else current.delete(sessionId);
    deliver({
      sessionId,
      snapshot: { toolApproval: next ? { id: next.id, kind: 'takeover', takeover: next.takeover } : null },
      ...(next ? { requestId: next.requestId } : {}),
      ...(ended ? { ended } : {}),
    });
  }

  function end(requestId: string, done: boolean): void {
    const bindings = cards.get(requestId) ?? [];
    cards.delete(requestId);
    for (const { bindingId, afterDone } of bindings) if (!(afterDone && done)) cardClosed(bindingId);
    const entry = open.get(requestId);
    if (!entry) return;
    open.delete(requestId);
    if (current.get(entry.sessionId) === requestId) settle(entry.sessionId, { id: entry.id, done });
  }

  return {
    onEvent(event: ConnectionClientEvent): void {
      if (event.type === 'serverRequest') {
        const request = (event as { request: { id: string | number; params: unknown } }).request;
        const params = recordOf(request.params) ?? {};
        const sessionId = String(params.threadId ?? '');
        const requestId = String(request.id);
        // A reconnected core offers what is still open again.
        const bindings = bindingsOf(params);
        if (bindings.length) cards.set(requestId, bindings);
        if (params.kind !== 'takeover' || !sessionId || open.has(requestId)) return;
        const cardId = recordOf(params.card)?.id;
        asked += 1;
        open.set(requestId, {
          requestId,
          sessionId,
          id: typeof cardId === 'string' && cardId ? cardId : requestId,
          order: typeof params.order === 'number' ? params.order : asked,
          takeover: recordOf(params.takeover),
        });
        settle(sessionId);
      } else if (event.type === 'serverRequestResolved') {
        const params = recordOf((event as { params?: unknown }).params) ?? {};
        const resolution = recordOf(params.resolution);
        end(
          String(params.requestId ?? ''),
          resolution?.kind === 'decided' && recordOf(resolution.decision)?.approved === true
        );
      }
    },
    /** What this feed follows now, to compare with a core it was cut off from. */
    following: (): string[] => [...new Set([...open.keys(), ...cards.keys()])],
    /** Ends every one of `followed` the core no longer has open: a takeover settled while the connection was down sends
     *  no resolution, and nothing else here would ever let its session go. `held` names each by its card. */
    reconcile(
      followed: readonly string[],
      pending: readonly (string | number)[],
      held: readonly CoreHeldTakeover[]
    ): void {
      const alive = new Set([...pending.map(String), ...held.map((entry) => entry.takeoverId)]);
      for (const requestId of followed) {
        if (!alive.has(requestId) && !alive.has(open.get(requestId)?.id ?? '')) end(requestId, false);
      }
    },
  };
}
