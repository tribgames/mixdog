// How the terminal calls read on the protocol, shared by the desktop's operation route and terminal host (main) and the phone's
// terminal adapter (renderer): the request a call becomes, what a reply is made into, and the pushes (output, activity, size owner)
// read from the core's feeds and sections, so both answer and push alike.
import { readRemoteTerminalRun, remoteTerminalRun, type DesktopTerminalRunRequest } from './terminal-command';
import { readTerminalActivityEvent, type TerminalActivityEvent } from './terminal-activity';
import type { TerminalSizeOwner, TerminalSizeOwnerEvent } from './terminal-size-owner';

const text = (value: unknown): string | undefined => (typeof value === 'string' && value ? value : undefined);

export type TerminalEnsureSize = { cols: number; rows: number };

/** A positive grid within the core's PTY bounds, 2..500 x 2..200. */
const ptyGrid = (cols: number, rows: number): TerminalEnsureSize => ({
  cols: Math.max(2, Math.min(500, cols)),
  rows: Math.max(2, Math.min(200, rows)),
});

function positiveGridSize(value: unknown): TerminalEnsureSize | undefined {
  if (!value || typeof value !== 'object') return undefined;
  const { cols, rows } = value as { cols?: unknown; rows?: unknown };
  const c = typeof cols === 'number' && Number.isFinite(cols) ? Math.floor(cols) : 0;
  const r = typeof rows === 'number' && Number.isFinite(rows) ? Math.floor(rows) : 0;
  if (!(c > 0 && r > 0)) return undefined;
  return ptyGrid(c, r);
}

/** `termEnsure(id, cwd, shell, size?)`: each string counts only when non-empty; a positive `{ cols, rows }`
 *  size is floored and clamped to `2..500 x 2..200` as initial PTY dimensions; with no id the core makes one. */
export function terminalEnsureRequest(
  tabId: unknown,
  cwd: unknown,
  profile: unknown,
  size?: unknown
): { method: 'terminal/ensure'; params: Record<string, unknown> } {
  const options: Record<string, unknown> = {};
  if (text(cwd)) options.cwd = cwd;
  if (text(profile)) options.profile = profile;
  const grid = positiveGridSize(size);
  if (grid) {
    options.cols = grid.cols;
    options.rows = grid.rows;
  }
  return { method: 'terminal/ensure', params: { ...(text(tabId) ? { tabId } : {}), options } };
}

/** `termResize(id, cols, rows, phoneOwner)` as the `terminal/resize` notification. The phone's call arrives as a JSON frame
 *  (NaN, Infinity and undefined arrive as null); each size is taken as a `Number`, and a claim that is not positive in both
 *  is a release, otherwise the size is floored and clamped to 2..500 x 2..200, 0 and NaN standing for 80 x 24. So every size
 *  the phone sends is one the core takes, a release included (a claim of 0 x 0). */
export function terminalResizeRequest(
  tabId: unknown,
  cols: unknown,
  rows: unknown,
  phoneOwner: unknown
): { tabId: string; cols: number; rows: number; claim?: true } {
  const sent = JSON.parse(JSON.stringify([tabId ?? null, cols ?? null, rows ?? null])) as unknown[];
  const id = String(sent[0] || '');
  const [width, height] = [Number(sent[1]), Number(sent[2])];
  if (phoneOwner === true && !(width > 0 && height > 0)) return { tabId: id, cols: 0, rows: 0, claim: true };
  const size = (value: number, fallback: number, max: number): number =>
    Math.max(2, Math.min(max, Math.floor(value) || fallback));
  return {
    tabId: id,
    cols: size(width, 80, 500),
    rows: size(height, 24, 200),
    ...(phoneOwner === true ? { claim: true as const } : {}),
  };
}

/** The grid the PTY had from `at` (UTF-16 units into the replay) on. */
export type TerminalReplayGrid = { at: number; cols: number; rows: number };

/** The `replayGrids` of an answer for a replay `length` units long: the first at 0, each later one no earlier (resizes with no output
 *  between share a place) and within the replay, every size positive and taken within the core's PTY bounds. Anything else (or none,
 *  from a core that does not record them) is undefined. */
export function terminalReplayGrids(value: unknown, length: number): TerminalReplayGrid[] | undefined {
  if (!Array.isArray(value) || value.length === 0) return undefined;
  const grids: TerminalReplayGrid[] = [];
  for (const entry of value as { at?: unknown; cols?: unknown; rows?: unknown }[]) {
    const { at, cols, rows } = entry ?? {};
    const previous = grids.at(-1);
    if (
      !Number.isSafeInteger(at) ||
      !Number.isSafeInteger(cols) ||
      !Number.isSafeInteger(rows) ||
      (cols as number) <= 0 ||
      (rows as number) <= 0 ||
      (at as number) > length ||
      (previous ? (at as number) < previous.at : at !== 0)
    )
      return undefined;
    grids.push({ at: at as number, ...ptyGrid(cols as number, rows as number) });
  }
  return grids;
}

/** The answer is `{id, replay, sizeOwner?}`; `sizeOwner` is left out when no phone owns the size, where the core writes null.
 *  `client` is the asking connection's key in the core's size-owner events; it is not part of the answer. `replayLeadUnit` is the lone
 *  low surrogate the replay starts with when its window cut a non-BMP character (the core's JSON cannot hold it): it goes back in front,
 *  and `replayGrids` count it. `spawned` (an ensure's), `replayGrids` and `conptyBuild` pass as the core gave them. */
export function terminalReply(reply: unknown): {
  id: string;
  replay: string;
  sizeOwner?: { cols: number; rows: number; own: boolean };
  replayGrids?: unknown;
  spawned?: unknown;
  conptyBuild?: unknown;
} {
  const { client: _client, sizeOwner, replayLeadUnit, ...rest } = (reply ?? {}) as Record<string, unknown>;
  if (typeof replayLeadUnit === 'number' && typeof rest.replay === 'string')
    rest.replay = String.fromCharCode(replayLeadUnit) + rest.replay;
  return { ...rest, ...(sizeOwner == null ? {} : { sizeOwner }) } as {
    id: string;
    replay: string;
    sizeOwner?: { cols: number; rows: number; own: boolean };
  };
}

/** `termActivity`: Node answered `[{id, state}]` of the tabs with a known state, in creation order; the section is `{<tabId>: state}`. */
export function terminalActivityRows(section: unknown): { id: string; state: unknown }[] {
  const value = section && typeof section === 'object' ? (section as Record<string, unknown>) : {};
  return Object.entries(value).map(([id, state]) => ({ id, state }));
}

/** The per-change `terminal-activity` events, from a change of the `terminalActivity` section: each tab whose state differs from
 *  `held` (the section as last read, which becomes this read) and `state: null` for a tab no longer listed. */
export function terminalActivityChanges(held: Map<string, unknown>, section: unknown): TerminalActivityEvent[] {
  const next = new Map(terminalActivityRows(section).map((row) => [row.id, row.state] as const));
  const events = [
    ...[...next].filter(([id, state]) => held.get(id) !== state).map(([id, state]) => ({ id, state })),
    ...[...held.keys()].filter((id) => !next.has(id)).map((id) => ({ id, state: null })),
  ];
  held.clear();
  for (const [id, state] of next) held.set(id, state);
  return events.map(readTerminalActivityEvent).filter((event): event is TerminalActivityEvent => event !== null);
}

/** The `termSizeOwner` events, from a change of the `terminalTabs` section against `held` (each tab's owner as last read, which
 *  becomes this read): a tab whose owner changed, and a zero size for a released claim on a tab still listed. A disposed tab pushes
 *  nothing: disposing clears its claims without an event. `own`: the claim is `client`'s, the connection
 *  key the core's replies name (a desktop window never claims, and passes ''). */
export function terminalSizeOwnerChanges(
  held: Map<string, TerminalSizeOwner>,
  section: unknown,
  client: string
): TerminalSizeOwnerEvent[] {
  const tabs = Array.isArray(section) ? (section as { id?: unknown; sizeOwner?: TerminalSizeOwner | null }[]) : [];
  const next = new Map<string, TerminalSizeOwner>();
  for (const tab of tabs) if (tab.sizeOwner) next.set(String(tab.id), tab.sizeOwner);
  const listed = new Set(tabs.map((tab) => String(tab.id)));
  const events: TerminalSizeOwnerEvent[] = [
    ...[...next]
      .filter(([id, owner]) => {
        const before = held.get(id);
        return !before || before.cols !== owner.cols || before.rows !== owner.rows || before.owner !== owner.owner;
      })
      .map(([id, owner]) => ({
        id,
        cols: owner.cols,
        rows: owner.rows,
        own: owner.owner !== '' && owner.owner === client,
      })),
    ...[...held.keys()]
      .filter((id) => !next.has(id) && listed.has(id))
      .map((id) => ({ id, cols: 0, rows: 0, own: false })),
  ];
  held.clear();
  for (const [id, owner] of next) held.set(id, owner);
  return events;
}

/** Which terminal of a tab id: the run of the core it came from, and its place among that run's terminals. The answers, the tab list
 *  and every frame of a terminal's output and exit name it; the terminals of two runs have no order. */
export type TerminalId = { core: string; incarnation: number };

/** The terminal a reply, a tab row or a frame names; none from a core that predates terminal names. */
export function terminalOf(value: unknown): TerminalId | undefined {
  const named = value as { core?: unknown; incarnation?: unknown } | null | undefined;
  return typeof named?.core === 'string' && typeof named.incarnation === 'number'
    ? { core: named.core, incarnation: named.incarnation }
    : undefined;
}

/** `a` against `b` within one run: negative is an earlier terminal, zero the same one, positive a later one. Another run's: no order. */
export function compareTerminals(a: TerminalId, b: TerminalId): number | undefined {
  return a.core === b.core ? a.incarnation - b.incarnation : undefined;
}

export type TerminalReplayCut = { stream: string; offset: number };

export function terminalReplayCut(reply: unknown): TerminalReplayCut | undefined {
  const cut = (reply as { replayCut?: Partial<TerminalReplayCut> } | null)?.replayCut;
  return typeof cut?.stream === 'string' &&
    typeof cut.offset === 'number' &&
    Number.isSafeInteger(cut.offset) &&
    cut.offset >= 0
    ? { stream: cut.stream, offset: cut.offset }
    : undefined;
}

type NodeBase64Buffer = { from(text: string, encoding: 'base64'): Uint8Array };
const nativeFromBase64 = (Uint8Array as unknown as { fromBase64?(text: string): Uint8Array }).fromBase64;
const nodeBuffer = (globalThis as { Buffer?: NodeBase64Buffer }).Buffer;

/** Output frames arrive many times a second on the renderer's main thread: the fastest decoder `runtime` has. */
export function base64Decoder(
  runtime: { native?: (text: string) => Uint8Array; node?: NodeBase64Buffer } = {
    native: nativeFromBase64,
    node: nodeBuffer,
  }
): (b64: string) => Uint8Array {
  const { native, node } = runtime;
  if (native) return (b64) => native.call(Uint8Array, b64);
  if (node)
    return (b64) => {
      const buffer = node.from(b64, 'base64');
      return new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength);
    };
  return (b64) => {
    const binary = atob(b64);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
    return bytes;
  };
}

const decodeBase64 = base64Decoder();

/** A terminal's output as `termData` text, per tab (`processHandle`): each `process/outputDelta` through its tab's streaming
 *  decoder, with the lone units at the edges of a frame cut inside a surrogate pair (the core's bytes cannot hold half a
 *  character). `end` drops a tab's decoder once its shell has exited, `keep` those of all tabs but `ids`. */
export function createTerminalOutputDecoder(): {
  text(params: unknown, cut?: TerminalReplayCut): { id: string; data: string };
  end(id: string): void;
  keep(ids: { has(id: string): boolean }): void;
} {
  const decoders = new Map<string, TextDecoder>();
  const unit = (value: unknown): string => (typeof value === 'number' ? String.fromCharCode(value) : '');
  return {
    text(params, cut) {
      const { processHandle, bytesB64, leadUnit, tailUnit, outputStream, outputOffset } = (params ?? {}) as Record<
        string,
        unknown
      >;
      const id = String(processHandle ?? '');
      if (cut && typeof outputOffset === 'number' && outputStream !== cut.stream) return { id, data: '' };
      const skip = cut && typeof outputOffset === 'number' ? Math.max(0, cut.offset - outputOffset) : 0;
      const bytes = decodeBase64(String(bytesB64 ?? ''));
      // A carried low surrogate belongs to the previous four-byte character; a trailing high unit belongs to the next one.
      const lead = !cut || typeof outputOffset !== 'number' || cut.offset < outputOffset ? unit(leadUnit) : '';
      const tail = skip <= bytes.length ? unit(tailUnit) : '';
      if (!lead && !tail && skip >= bytes.length) return { id, data: '' };
      let decoder = decoders.get(id);
      if (!decoder) {
        decoder = new TextDecoder();
        decoders.set(id, decoder);
      }
      return { id, data: lead + decoder.decode(bytes.subarray(skip), { stream: true }) + tail };
    },
    end: (id) => void decoders.delete(id),
    keep(ids) {
      for (const id of [...decoders.keys()]) if (!ids.has(id)) decoders.delete(id);
    },
  };
}

/** What a paired client is told of `ui/openRequested{kind: 'terminal'}`: no ack id and no path, or null
 *  when the payload is not a reveal. */
export function terminalRunPush(open: unknown): DesktopTerminalRunRequest | null {
  const { kind: _kind, ...request } = (open ?? {}) as Record<string, unknown>;
  return readRemoteTerminalRun(remoteTerminalRun(request as unknown as DesktopTerminalRunRequest));
}
