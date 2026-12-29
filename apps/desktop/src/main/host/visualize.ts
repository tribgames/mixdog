/**
 * `host/visualize/command{...request}` → the visualize service's result, and
 * the visualize tabs' state for the core (`hostState.visualize`). This is the
 * loopback bridge without its listener: the params are the bridge's request
 * body, the result is the value the bridge wrapped as `{ ...value, ok: true }`,
 * and a failure carries the same message the bridge answered as `{ ok: false, error }`.
 */
import type { HostVisualizeCommandParams, VisualizeHostValue } from '../../../../../packages/protocol/src/index.ts';
import { type VisualizeHostEvent, type VisualizeHostState, visualizePictureId } from '../../shared/visualize';
import { HOST_COMMAND_FAILED, HostRpcError, type HostConnection, objectParams } from './connection';
import { HOST_STATE_SET, sendHostState } from './browser-tabs';
import { MAX_INLINE_RESULT_BYTES, uploadBlob } from './browser-engine/blob-upload';
import { requiredVisualizeTabCommand } from '../ipc-validation';

const HOST_VISUALIZE_COMMAND = 'host/visualize/command';
/** The base64 of a capture that leaves room in the frame for the rest of its result. */
const MAX_INLINE_IMAGE_CHARS = 128 * 1024;

export interface VisualizeControl {
  /** The visualize service's `execute` (what the bridge ran). */
  execute(command: object): Promise<unknown>;
  /** The service's `command`: a panel tab command (what the window's own IPC ran). */
  command(command: ReturnType<typeof requiredVisualizeTabCommand>): Promise<unknown>;
  /** The service's `exportForDevice`: a pane's PNG / PDF drawn into a fresh temp folder; `{path, pages?}`. */
  exportForDevice(command: ReturnType<typeof requiredVisualizeTabCommand>): Promise<unknown>;
  /** The service's `paneText`: a displayed pane's source text. */
  paneText(sessionId: string, tabId: string, pane: number): Promise<{ text: string }>;
  /** The service's `hostSnapshot`: every session's host state (a list), sent again on a claim. */
  snapshot(): VisualizeHostState[];
}

/** The core marks an export for a device with `input.forDevice`; no other action carries it. */
function forDevice(input: unknown): boolean {
  return !!input && typeof input === 'object' && (input as { forDevice?: unknown }).forDevice === true;
}

/** The characters of one piece of an inline source: escaped, still under the core's inbound frame (`PART_CHARS`,
 *  mixdog-exthost visualize_panes.rs). */
const INLINE_PIECE_CHARS = 40_000;

/** `paneInline`: an inline pane's source from `offset`, a piece at a time, for a paired device the core reads it for (the
 *  state the core keeps leaves it out, `visualizeWireState`). */
async function inlinePiece(control: VisualizeControl, input: unknown): Promise<{ source: string; more: boolean }> {
  const { sessionId, tabId, pane, offset } = input as {
    sessionId: string;
    tabId: string;
    pane: number;
    offset: number;
  };
  const { text } = await control.paneText(sessionId, tabId, pane);
  let end = Math.min(text.length, offset + INLINE_PIECE_CHARS);
  // Half a surrogate pair is no JSON text.
  if (end < text.length && /[\uD800-\uDBFF]/.test(text[end - 1])) end -= 1;
  return { source: text.slice(offset, end), more: end < text.length };
}

/** What the core keeps of a session's tabs (`VisualizePanes`) is each tab's cwd and each pane's kind, path and root, and
 *  whether history is empty; the rest goes on to the paired devices. So the wire state leaves out what is large and pulled
 *  from the desktop once it is shown: card thumbnails (60 KiB per tab; a card on a device's screen asks for the one
 *  `thumbnailId` names, or, for as long as that is `thumbnailOffline`, once) and inline sources (`deferred`, as a paired
 *  device's snapshot has them); and problems and annotations (up to 120 per tab). What stays is bounded: per session at
 *  most 8 tabs of up to 3 panes and 20 versions of 20 turns, and 50 history items. */
function visualizeWireState(state: VisualizeHostState): VisualizeHostState {
  return {
    ...state,
    tabs: state.tabs.map(({ thumbnail, problems: _problems, annotations: _annotations, ...tab }) => ({
      ...tab,
      ...(thumbnail ? { thumbnailId: visualizePictureId(thumbnail) } : {}),
      panes: tab.panes.map((pane) =>
        pane.inline
          ? {
              ...pane,
              inline: {
                kind: pane.inline.kind,
                source: '',
                ...(pane.inline.title ? { title: pane.inline.title } : {}),
                deferred: true as const,
              },
            }
          : pane
      ),
    })),
  };
}

/** One `host/state/set{key:'visualize'}` carrying `value` whole, whatever its size: a value over the frame budget is
 *  uploaded with `blob/put` and named by `{$blobRef, as:'text'}`, which the core expands to the JSON text before the
 *  method runs and parses as the snapshot or event it is. The snapshot replaces the core's whole map in one call, so it is
 *  atomic at any size. */
async function sendVisualizeValue(
  connection: HostConnection,
  value: VisualizeHostEvent | VisualizeHostState[]
): Promise<void> {
  const text = JSON.stringify(value);
  const bytes = Buffer.from(text, 'utf8');
  if (bytes.byteLength <= MAX_INLINE_RESULT_BYTES) {
    await sendHostState(connection, { key: 'visualize', value: value as VisualizeHostValue });
    return;
  }
  const { digest } = await uploadBlob(connection, bytes, 'application/json');
  await connection.request(HOST_STATE_SET, { key: 'visualize', value: { $blobRef: digest, as: 'text' } });
}

/** The result of a command: a capture too large for the core's inbound frame goes ahead of it as a blob. */
async function withLargeImage(connection: HostConnection, result: unknown): Promise<unknown> {
  const image = (result as { image?: { mimeType: string; data: string } } | null)?.image;
  if (!image || image.data.length <= MAX_INLINE_IMAGE_CHARS) return result ?? null;
  const blob = await uploadBlob(connection, Buffer.from(image.data, 'base64'), image.mimeType);
  return { ...(result as object), image: { mimeType: image.mimeType, blob } };
}

export function createVisualizeHost(
  connection: HostConnection,
  control: () => VisualizeControl | Promise<VisualizeControl>,
  /** The claim-time snapshot could not be sent (change events report through the publisher's own path). */
  onPublishFailed: (error: unknown) => void,
  /** Synchronous peek at an already-loaded visualize host (when omitted, `control()` is used directly). */
  loadedControl?: () => VisualizeControl | null
) {
  connection.handleRequest(HOST_VISUALIZE_COMMAND, async (params) => {
    const command = objectParams<HostVisualizeCommandParams>(params, HOST_VISUALIZE_COMMAND);
    try {
      if (command.action === 'export' && forDevice(command.input)) {
        // A paired device's export (the core's `export` transfer source): what main's
        // `visualizeExport` host method ran (remote-visualize.ts:329, index.ts `visualizeExport`).
        const valid = requiredVisualizeTabCommand({ ...(command.input as object), action: 'export' });
        if (valid.action !== 'export' || valid.format === 'project') throw new TypeError('export format is invalid.');
        return (await (await control()).exportForDevice(valid)) ?? null;
      }
      if ((command as { action?: unknown }).action === 'paneInline')
        return await inlinePiece(await control(), command.input);
      // The bridge's body names its session and cwd itself; a panel tab command
      // (`visualize/command` of a window or a paired device) carries them in `input`.
      if ((command as { sessionId?: unknown }).sessionId === undefined) {
        const valid = requiredVisualizeTabCommand({ ...(command.input as object), action: command.action });
        return (await (await control()).command(valid)) ?? null;
      }
      return await withLargeImage(connection, await (await control()).execute(command));
    } catch (error) {
      throw new HostRpcError(HOST_COMMAND_FAILED, (error as Error)?.message || String(error));
    }
  });
  // A large value is uploaded before its request goes: one queue, so a change published during a snapshot's upload is
  // sent after the snapshot. Every publication is built from the state at the moment it is enqueued (an event already
  // carries its session's state from when it was made), so enqueue order is also state order: a snapshot that waits behind
  // earlier work is not followed by an older event. The core applies one connection's publications in the order they
  // arrive on it, so no number or clock orders them.
  let queue: Promise<unknown> = Promise.resolve();
  const enqueue = (value: Parameters<typeof sendVisualizeValue>[1]): Promise<void> => {
    const sent = queue.then(() => sendVisualizeValue(connection, value));
    queue = sent.catch(() => undefined);
    return sent;
  };
  return {
    /** A change event of the service's `publishRemote`. */
    publish: (event: VisualizeHostEvent): Promise<void> =>
      enqueue({ ...event, ...(event.state ? { state: visualizeWireState(event.state) } : {}) }),
    /** After a claim: the core learns every session's tabs again, in one value (it replaces the core's whole map). */
    start(): void {
      try {
        if (loadedControl) {
          const loaded = loadedControl();
          void enqueue(loaded ? loaded.snapshot().map(visualizeWireState) : []).catch(onPublishFailed);
          return;
        }
        const resolved = control();
        if (resolved instanceof Promise) {
          void resolved.then((ready) => enqueue(ready.snapshot().map(visualizeWireState))).catch(onPublishFailed);
          return;
        }
        void enqueue(resolved.snapshot().map(visualizeWireState)).catch(onPublishFailed);
      } catch (error) {
        onPublishFailed(error);
      }
    },
  };
}
