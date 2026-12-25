// The starts of Studio runs, asked for through main: a window that asked for one may be gone before the core answers, and the
// window that shows the Studio by then hears the answer by the id the start was given as it was pressed.
import { coreErrorForWindow } from '../../shared/core-lanes/core-error';
import type { StudioStartAnswer } from '../../shared/separate-window';
import { sizedCall, type SizedCallClient } from '../../renderer/core-direct/sized-call';
import { putBlobRef } from '../core-blob-ref';
import type { ProtocolConnection } from '../protocol/connection';

export interface StudioStarts {
  /** Sends the start `id` once. */
  start(id: string, input: unknown): Promise<StudioStartAnswer>;
  /** The answer of the start `id`, null for one that was heard or never made. */
  answer(id: string): Promise<StudioStartAnswer> | null;
  /** The window that shows the Studio has the answer of `id`. */
  heard(id: string): void;
}

/** A refusal crosses as data: the page's bridge keeps no more of an Error than its message. */
function refusal(error: unknown): StudioStartAnswer {
  const { message, code, details } = coreErrorForWindow(error) as Error & { code?: unknown; details?: unknown };
  return {
    refused: {
      message: message ?? String(error),
      ...(typeof code === 'string' ? { code } : {}),
      ...(details ? { details } : {}),
    },
  };
}

export function createStudioStarts(send: (input: unknown) => Promise<unknown>): StudioStarts {
  const starts = new Map<string, Promise<StudioStartAnswer>>();
  return {
    start(id, input) {
      const running = starts.get(id) ?? send(input).then((run) => ({ run }), refusal);
      starts.set(id, running);
      return running;
    },
    answer: (id) => starts.get(id) ?? null,
    heard: (id) => void starts.delete(id),
  };
}

/** Asks the core for the run; pictures and clips too large for one frame go up as blobs. */
export async function sendStudioStart(
  protocol: Pick<ProtocolConnection, 'call' | 'client' | 'whenSynced'>,
  input: unknown
): Promise<unknown> {
  await protocol.whenSynced();
  const { server } = (protocol.client() ?? {}) as Partial<SizedCallClient>;
  return sizedCall(
    {
      server: server ?? { limits: {} },
      call: (method, params) => protocol.call(method, params),
      putBlob: async (bytes) => ({ blob: { digest: (await putBlobRef(protocol, bytes, 'base64')).$blobRef } }),
    },
    'media/startMediaJob',
    { input }
  );
}
