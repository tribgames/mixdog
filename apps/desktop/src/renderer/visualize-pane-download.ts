// A visualize pane's file saved on a paired device: the download path of any other file (progress, stop, going on after a lost
// connection, the phone's own store of what it was shown), over the pane's leave to read it instead of a download lease.
import type { VisualizePaneFileRead } from '../shared/visualize';
import { startFileDownload } from './file-download-panel';
import {
  BLOB_FALLBACK_MAX_BYTES,
  defaultFileDownloadEnvironment,
  type FileDownloadEnvironment,
} from './file-download-transfer';
import { rangeBytes, REMOTE_PREVIEW_CHUNK_BYTES } from './remote-file-range';

const TRANSFER = 'pane';

function paneEnvironment(
  base: FileDownloadEnvironment,
  name: string,
  open: () => Promise<VisualizePaneFileRead>
): FileDownloadEnvironment {
  let file: VisualizePaneFileRead | null = null;
  const opened = (): VisualizePaneFileRead => {
    if (!file) throw new Error('The pane is not opened.');
    return file;
  };
  const described = () => {
    const { mime, size, version } = opened();
    return { name, mime, size, version, expiresAt: Number.POSITIVE_INFINITY };
  };
  return {
    ...base,
    laneUrl: () => opened().laneUrl() || null,
    api: {
      available: () => true,
      async authorize() {
        file = await open();
        return { grantId: TRANSFER, ...described() };
      },
      begin: async () => ({ transferId: TRANSFER, rangeMaxBytes: REMOTE_PREVIEW_CHUNK_BYTES, ...described() }),
      async readRange(transferId, offset, length, _version, signal) {
        const { size } = opened();
        const answer = await opened().range(offset, length, signal);
        const data = rangeBytes(answer.data);
        const end = offset + data.length;
        return {
          transferId,
          offset: answer.offset,
          length: data.length,
          data,
          version: answer.version ?? '',
          eof: end >= size,
        };
      },
      finish: async (transferId) => ({ transferId, size: opened().size, version: opened().version }),
      abort: async () => true,
    },
  };
}

/** Starts the download of the pane `key` names, or answers false where this device has to be handed it whole. `open` asks for the
 *  pane's file again (another lease of it); `first`: as it was just opened. */
export async function startPaneDownload(
  { sessionId, key, name }: { sessionId: string; key: string; name: string },
  first: VisualizePaneFileRead,
  open: () => Promise<VisualizePaneFileRead>
): Promise<boolean> {
  const base = defaultFileDownloadEnvironment();
  if (first.size > BLOB_FALLBACK_MAX_BYTES && (await base.sink()).kind === 'browser') return false;
  let fresh: VisualizePaneFileRead | null = first;
  const next = async (): Promise<VisualizePaneFileRead> => {
    const file = fresh ?? (await open());
    fresh = null;
    return file;
  };
  startFileDownload(
    { kind: 'export', sessionId, exportId: `${TRANSFER}:${key}` },
    name,
    paneEnvironment(base, name, next)
  );
  return true;
}
