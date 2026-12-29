import type { PageOptions, ProtocolClient, SessionFold } from '../../../../packages/protocol-client/src/index.ts';
import {
  FileDownloadError,
  FILE_DOWNLOAD_MAX_BYTES,
  FILE_DOWNLOAD_PURPOSES,
  FILE_DOWNLOAD_RANGE_MAX_BYTES,
  type FileDownloadChunk,
  type FileDownloadPurpose,
} from '../shared/file-downloads';
import { requiredString } from '../shared/remote-arguments';
import { VISUALIZE_EXPORT_ID_PREFIX } from '../shared/visualize';
import {
  fileSearchLimit,
  hostDirectoryPath,
  lspDocumentInput,
  lspRequestInput,
  projectDisplayName,
  relativePaths,
  textFileContent,
  textFileEncoding,
  workspaceSearchOptions,
  workspaceTextWrites,
} from '../shared/remote-files-arguments';
import { projectSummaries } from '../main/protocol/service-route';
import { record } from './record-utils';
import type { PhoneProtocolAdapter, PhoneProtocolHost } from './remote-shim-protocol';
import { remoteConnectionInterruptedError } from './remote-connection-state';
import { concat, rangeBytes, sameFileVersion, type RangeResult } from './remote-file-range';
import { phoneTransferCall } from './remote-transfer-call';

type Client = ProtocolClient<SessionFold>;
type Params = Record<string, unknown>;

const DESKTOP_UNAVAILABLE = 'The desktop app is unavailable on this connection.';
// Code points per text window. The core bounds none (service/file_calls.rs `maxChars`); its writer sends one answer past the 512 KiB
// control reserve whole and holds others for it within 8 MiB (writer.rs `queue_answer`). 400 000 code points are at most 2.4 MB on the
// wire (a control character escapes to six), under the 5.3 MiB answer of the 4 MiB preview range the core serves (preview.rs
// `RANGE_MAX`).
const READ_WINDOW_CHARS = 400_000;
/** The most bytes a character of text takes in an answer: a control character escapes to six. */
const TEXT_CHAR_MAX_BYTES = 6;
// A multiple of three, so full pages can be concatenated as base64 without intermediate padding.
// At this size even the base64 reply plus its envelope fits in a 256 KiB control frame.
const DOWNLOAD_RPC_PAGE_BYTES = 180 * 1024;
const FILE_CHANGED = 'File changed on disk. Reload or keep your edits before saving.';

/** What a domain failure was to Node's page: the error's text, and its `code` when Node's error had one (a system error's
 *  `ENOENT`, `PROJECT_UNAVAILABLE`, ...). The core names those codes in capitals; its own reasons are camel case. A call that needs the
 *  PC's window while none is connected is Node's "unavailable" TypeError. */
export function failure(error: unknown): unknown {
  const data = (error as { detail?: { data?: Record<string, unknown> } } | null)?.detail?.data;
  if (!data) return error;
  if (data.reason === 'capabilityUnavailable' && data.capability === 'desktopHost')
    return new TypeError(DESKTOP_UNAVAILABLE);
  // A refused argument names its sentence (Node's TypeError text); a stale save is Node's one sentence for it.
  // The core's error stays reachable as the cause (its code and data, whole).
  if (data.reason === 'invalidParams' && typeof data.expected === 'string' && data.expected)
    return new TypeError(data.expected, { cause: error });
  if (data.reason === 'preconditionFailed') return new Error(FILE_CHANGED);
  if (data.reason !== 'domainError') return error;
  const text = data.message;
  if (typeof text !== 'string' || !text) return error;
  // A folder that does not exist: the core gives the path as the caller wrote it, which is all the OS error names.
  if (data.code === 'pathMissing')
    return Object.assign(new Error(`ENOENT: no such file or directory, realpath '${text}'`), { code: 'ENOENT' });
  const rebuilt: Error & { code?: string } = new Error(text);
  // The preview worker's refusals are plain Errors in Node; their code only routes the text through the core.
  const plainInNode =
    data.code === 'NO_PREVIEW_FOR_TYPE' ||
    data.code === 'NOT_A_FILE' ||
    data.code === 'PATH_OUTSIDE_PROJECT' ||
    data.code === 'HOST_COMMAND_FAILED';
  if (!plainInNode && typeof data.code === 'string' && /^([A-Z][A-Z0-9_]+|file-download:[a-z-]+)$/.test(data.code))
    rebuilt.code = data.code;
  return rebuilt;
}

const rpcClient = async (client: Client, method: string, params: Params): Promise<unknown> => {
  try {
    // `nodeErrors` (projectFs calls only; the other methods' params are closed): this is the phone's call, so an entry beyond its project is
    // answered as Node's plain `Error`, not the core's permission refusal.
    return await phoneTransferCall(
      client,
      method,
      method.startsWith('projectFs/') ? { ...params, nodeErrors: true } : params
    );
  } catch (error) {
    throw failure(error);
  }
};

/** A PC on 1.5.5 knows `definition` and `outline` only by these names. */
const FORMER_CODE_GRAPH_MODES: Record<string, string | undefined> = { definition: 'find_symbol', outline: 'symbols' };

/** 1.5.5's `project/codeGraph` refusing a mode it does not know (project_calls.rs: `WsError::invalid("mode is invalid.")`). */
function refusedCodeGraphMode(error: unknown): boolean {
  const data = (error as { cause?: { detail?: { data?: Record<string, unknown> } } } | null)?.cause?.detail?.data;
  return data?.reason === 'invalidParams' && data.expected === 'mode is invalid.';
}

export const rpc = async (host: PhoneProtocolHost, method: string, params: Params): Promise<unknown> =>
  rpcClient(host.client(), method, params);

/** `remoteFileTarget`: a one-file permission names the file by its token (the core redeems it), else a project and a path in it. */
function fileTarget(projectPath: unknown, relPath: unknown, accessToken: unknown): Params {
  if (typeof accessToken === 'string' && accessToken.length > 0) {
    const token = requiredString(accessToken, 'file access token', 128);
    return {
      root: requiredString(projectPath, 'projectPath'),
      rel: requiredString(relPath, 'relPath'),
      accessToken: token,
    };
  }
  return { root: requiredString(projectPath, 'projectPath'), rel: requiredString(relPath, 'relPath', 4_096) };
}

const void_ = async (promise: Promise<unknown>): Promise<null> => {
  await promise;
  return null;
};

const entryPath = async (host: PhoneProtocolHost, target: Params): Promise<string> =>
  ((await rpc(host, 'projectFs/entryPath', target)) as { path: string }).path;

/** The folder and name of a granted file (Node's `remoteFileTarget`: `root` is the granted file's folder, `rel` its name). */
async function grantedPlace(host: PhoneProtocolHost, target: Params): Promise<{ root: string; rel: string }> {
  const path = await entryPath(host, target);
  const cut = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  return { root: path.slice(0, cut), rel: path.slice(cut + 1) };
}

// A paired phone's downloads (Node's `fileDownloadRemoteMethods`, main/file-downloads.ts:960-1070 at b6f10295a).
// The arguments are checked here, in Node's order and with its sentences. The conversation a request names is the core's to resolve
// (Node's `sessionRow` / `projectRoot`), and its deletion ends the grant.
const DOWNLOAD_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const DOWNLOAD_VERSION = /^[A-Za-z0-9_-]{43}$/;
const SESSION_ID = /^[A-Za-z0-9_-]+$/;

function plainRecord(value: unknown, name: string): Params {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new TypeError(`${name} is invalid.`);
  return value as Params;
}

function requiredText(value: unknown, name: string, maximum: number): string {
  const text = requiredString(value, name, maximum);
  if (text.includes('\0')) throw new TypeError(`${name} is invalid.`);
  return text;
}

function requiredSessionId(value: unknown): string {
  const id = requiredString(value, 'session id', 256);
  if (!SESSION_ID.test(id)) throw new TypeError('session id is invalid.');
  return id;
}

function downloadId(value: unknown, name: string): string {
  if (typeof value !== 'string' || !DOWNLOAD_ID.test(value)) throw new TypeError(`${name} is invalid.`);
  return value;
}

/** Node's `path.isAbsolute` on the PC (a Windows host also takes the POSIX form). */
const isAbsolutePath = (path: string): boolean => /^([\\/]|[A-Za-z]:[\\/])/.test(path);

const MEDIA_ASSET_ID = /^[A-Za-z0-9_-]{1,128}$/;

const ATTACHMENT_ID = /^[a-f0-9]{64}$/;

type DownloadRequest = { sessionId: string; purpose: FileDownloadPurpose } & (
  | { kind: 'project'; relPath: string }
  | { kind: 'session'; path: string }
  | { kind: 'media'; assetId: string }
  | { kind: 'link'; itemId: string; href: string }
  | { kind: 'attachment'; attachmentId: string }
  | { kind: 'folder'; path: string }
  | { kind: 'export'; input: Params }
);

/** The render a visualize export names (remote-protocol-visualize.ts `visualizeExport`): the core's `export` transfer source draws it
 *  when the download is authorized. */
function exportInput(exportId: unknown): Params {
  if (typeof exportId !== 'string' || !exportId.startsWith(VISUALIZE_EXPORT_ID_PREFIX))
    throw new TypeError('download source is invalid.');
  let named: unknown;
  try {
    named = JSON.parse(exportId.slice(VISUALIZE_EXPORT_ID_PREFIX.length));
  } catch {
    throw new TypeError('download source is invalid.');
  }
  return plainRecord(named, 'download source');
}

function downloadRequest(value: unknown): DownloadRequest {
  const request = plainRecord(value, 'download request');
  const source = plainRecord(request.source, 'download source');
  const purpose = request.purpose as FileDownloadPurpose;
  if (!FILE_DOWNLOAD_PURPOSES.includes(purpose)) throw new TypeError('download purpose is invalid.');
  const sessionId = requiredSessionId(source.sessionId);
  if (source.kind === 'project') {
    const relPath = requiredText(source.relPath, 'relPath', 4_096);
    if (isAbsolutePath(relPath)) throw new TypeError('relPath must be project-relative.');
    return { kind: 'project', sessionId, relPath, purpose };
  }
  if (source.kind === 'link') {
    return {
      kind: 'link',
      sessionId,
      itemId: requiredText(source.itemId, 'item id', 256),
      href: requiredText(source.href, 'href', 4_096),
      purpose,
    };
  }
  if (source.kind === 'attachment') {
    if (typeof source.attachmentId !== 'string' || !ATTACHMENT_ID.test(source.attachmentId))
      throw new TypeError('attachment id is invalid.');
    return { kind: 'attachment', sessionId, attachmentId: source.attachmentId, purpose };
  }
  if (source.kind === 'export') return { kind: 'export', sessionId, input: exportInput(source.exportId), purpose };
  if (source.kind === 'session' || source.kind === 'folder')
    return { kind: source.kind, sessionId, path: requiredText(source.path, 'path', 4_096), purpose };
  if (source.kind === 'media') {
    const assetId = requiredText(source.assetId, 'asset id', 128);
    if (!MEDIA_ASSET_ID.test(assetId)) throw new TypeError('asset id is invalid.');
    return { kind: 'media', sessionId, assetId, purpose };
  }
  throw new TypeError('download source is invalid.');
}

function readSource(request: DownloadRequest): Params {
  switch (request.kind) {
    case 'project':
      return { kind: 'file', rel: request.relPath };
    case 'media':
      return { kind: 'mediaAsset', assetId: request.assetId };
    case 'link':
      return { kind: 'link', itemId: request.itemId, href: request.href };
    case 'attachment':
      return { kind: 'attachment', attachmentId: request.attachmentId };
    case 'folder':
      return { kind: 'folder', path: request.path };
    case 'export':
      return { kind: 'export', input: request.input };
    case 'session':
      return { kind: 'sessionFile', path: request.path };
  }
}

/** The conversation, its project and its folder are the core's to resolve from its own catalog (Node's `sessionRow` / `projectRoot`): a
 *  conversation it does not list is Node's `unavailable`, whoever asks, so the request names only the conversation and the file. */
function authorizeDownload(host: PhoneProtocolHost, value: unknown): Promise<unknown> {
  const request = downloadRequest(value);
  const source = readSource(request);
  return rpc(host, 'transfer/authorizeRead', { sessionId: request.sessionId, source, purpose: request.purpose });
}

function downloadRange(transferId: unknown, offset: unknown, length: unknown, version: unknown) {
  const id = downloadId(transferId, 'transfer id');
  if (typeof offset !== 'number' || !Number.isSafeInteger(offset) || offset < 0 || offset > FILE_DOWNLOAD_MAX_BYTES)
    throw new TypeError('offset is invalid.');
  if (
    typeof length !== 'number' ||
    !Number.isSafeInteger(length) ||
    length < 1 ||
    length > FILE_DOWNLOAD_RANGE_MAX_BYTES
  )
    throw new TypeError('length is invalid.');
  if (typeof version !== 'string' || !DOWNLOAD_VERSION.test(version)) throw new TypeError('version is invalid.');
  return { transferId: id, offset, length, version };
}

/** Keep the save sink's range contract while keeping every core reply bounded and what is on its way fitted to the link.
 * The core checks the same transfer owner and version on each page; the pages are read together and joined in order. */
async function readDownloadRange(
  host: PhoneProtocolHost,
  request: ReturnType<typeof downloadRange>
): Promise<FileDownloadChunk> {
  const client = host.client();
  const pages = await client.bulkReads.pages(
    request.offset,
    request.offset + request.length,
    DOWNLOAD_RPC_PAGE_BYTES,
    async (offset, length) => {
      const page = (await rpcClient(client, 'transfer/readRange', { ...request, offset, length })) as FileDownloadChunk;
      if (
        page.transferId !== request.transferId ||
        page.offset !== offset ||
        page.version !== request.version ||
        !Number.isSafeInteger(page.length) ||
        page.length < 0 ||
        page.length > length ||
        (page.length !== length && !page.eof)
      ) {
        throw new FileDownloadError('changed', 'The file changed on the host.');
      }
      host.transferProgress?.();
      return page;
    },
    { last: (page, length) => page.eof || page.length < length, signal: host.signal }
  );
  const read = pages.reduce((sum, page) => sum + page.length, 0);
  return {
    ...request,
    length: read,
    eof: pages.some((page) => page.eof),
    data: joinPages(pages.map((page) => page.data)),
  };
}

/** Pages that all came as base64 join as base64 (each but the last is a multiple of three bytes); raw pages join as bytes. */
export const joinPages = (pages: Array<string | Uint8Array>): string | Uint8Array =>
  pages.every((page) => typeof page === 'string') ? pages.join('') : concat(pages.map(rangeBytes));

const dataBytes = (data: string | Uint8Array): number =>
  typeof data === 'string' ? (data.length / 4) * 3 - (data.match(/=*$/)?.[0].length ?? 0) : data.byteLength;

/** One preview range, its pages fitted to the link. Pages of two versions of the file answer no bytes, which the reader takes as
 *  the change it is (`readRemoteFile`). */
async function readPreviewRange(
  host: PhoneProtocolHost,
  target: Params,
  offset: number,
  length: number
): Promise<RangeResult> {
  const client = host.client();
  const pages = await client.bulkReads.pages(
    offset,
    offset + length,
    length,
    async (at, bytes) => {
      const page = (await rpcClient(client, 'projectFs/previewRange', {
        ...target,
        offset: at,
        length: bytes,
      })) as RangeResult;
      host.transferProgress?.();
      return page;
    },
    {
      last: (page, bytes) => {
        const read = dataBytes(page.data);
        return read < bytes || page.offset + read >= page.size;
      },
      signal: host.signal,
    }
  );
  const [first] = pages;
  const whole = pages.every((page) => sameFileVersion(page, first));
  return { ...first, data: whole ? joinPages(pages.map((page) => page.data)) : '' };
}

let nextSearch = 1;

async function searchFiles(
  host: PhoneProtocolHost,
  root: string,
  query: string,
  limit: number,
  ignored: boolean,
  directories: boolean
): Promise<string[]> {
  const client: Client = host.client();
  const sessionId = `phone-search-${nextSearch++}`;
  let files: string[] = [];
  let finish!: () => void;
  let interrupt!: (error: Error) => void;
  const completed = new Promise<void>((resolve, reject) => {
    finish = resolve;
    interrupt = reject;
  });
  completed.catch(() => undefined);
  // The core echoes the query with each unpaired surrogate read as U+FFFD (decisions.md "frame-lone-surrogate" (a)).
  const echoed = query.replace(/[\ud800-\udfff]/gu, '\ufffd');
  const off = client.on((event) => {
    // The search's frames are this connection's: once it ends, no completion arrives (a restarted core has no such search).
    if (event.type === 'status' && event.status.state !== 'ready') interrupt(remoteConnectionInterruptedError());
    if (event.type !== 'notification') return;
    const { method, params } = event.notification as {
      method: string;
      params?: { sessionId?: string; query?: string; files?: Array<{ path: string; matchType: string }> };
    };
    if (params?.sessionId !== sessionId) return;
    // A folder's path ends with a slash, as Node's file search names it.
    if (method === 'search/updated' && params.query === echoed)
      files = (params.files ?? []).map((row) => (row.matchType === 'directory' ? `${row.path}/` : row.path));
    else if (method === 'search/completed' && params.query === echoed) finish();
  });
  try {
    await rpc(host, 'search/start', {
      sessionId,
      roots: [root],
      limit,
      includeIgnored: ignored,
      includeDirectories: directories,
    });
    try {
      await rpc(host, 'search/update', { sessionId, query });
      await completed;
    } finally {
      await rpc(host, 'search/stop', { sessionId }).catch(() => undefined);
    }
  } finally {
    off();
  }
  return files;
}

export const adapter: PhoneProtocolAdapter = {
  group: 'files',
  calls: {
    // ── the project list ──
    listProjects: async (_params, host) => projectSummaries(await rpc(host, 'project/list', {})),
    addProject: ([projectPath], host) => {
      const path = requiredString(projectPath, 'projectPath');
      return void_(rpc(host, 'project/create', { path }));
    },
    renameProject: ([projectPath, alias], host) => {
      const path = requiredString(projectPath, 'projectPath');
      const display = projectDisplayName(alias);
      return void_(rpc(host, 'project/update', { path, alias: display }));
    },
    removeProject: ([projectPath], host) => {
      const path = requiredString(projectPath, 'projectPath');
      return (async () => {
        // The core's delete is idempotent; Node's registry refuses a project that is not registered.
        const { removed } = (await rpc(host, 'project/delete', { path })) as { removed: boolean };
        if (!removed) throw Object.assign(new Error('Project is not available.'), { code: 'PROJECT_UNAVAILABLE' });
      })();
    },
    listHostDirectories: ([path], host) => {
      const checked = hostDirectoryPath(path);
      return rpc(host, 'projectFs/browseDirs', { path: checked });
    },
    listProjectDir: ([projectPath, relDir], host) => {
      const root = requiredString(projectPath, 'projectPath');
      return rpc(host, 'projectFs/listDir', { root, rel: typeof relDir === 'string' ? relDir : '' });
    },
    // ── files ──
    readProjectFile: ([projectPath, relPath, accessToken], host) => {
      const target = fileTarget(projectPath, relPath, accessToken);
      return (async () => {
        // A file up to 10 MiB comes a window at a time and is joined. The first window reads the file once and names that read
        // (`readId`); the windows after it come from the same read, so the join is one version of the file.
        const client = host.client();
        const windows = (from: number, end: number, place: Params, pacing: PageOptions<Params>): Promise<Params[]> =>
          client.bulkReads.pages(
            from,
            end,
            READ_WINDOW_CHARS,
            async (fromChar, maxChars) =>
              (await rpcClient(client, 'projectFs/readText', {
                ...target,
                authorized: true,
                ...(place.readId === undefined ? {} : { ...place, fromChar }),
                maxChars,
              })) as Params,
            { unit: TEXT_CHAR_MAX_BYTES, signal: host.signal, ...pacing }
          );
        const [first] = await windows(0, READ_WINDOW_CHARS, {}, { whole: true });
        const { nextChar, readId, totalChars, ...file } = first;
        const texts = [first.content];
        if (typeof totalChars === 'number') {
          const weight = client.bulkReads.weightOf(first, READ_WINDOW_CHARS);
          const rest = await windows(READ_WINDOW_CHARS, totalChars, { readId }, { weight });
          texts.push(...rest.map((window) => window.content));
        } else {
          // A PC that states no `totalChars` drops the read with the window that reaches its end: one at a time.
          for (let from = nextChar; typeof from === 'number'; ) {
            const [window] = await windows(from, from + READ_WINDOW_CHARS, { readId }, { whole: true });
            texts.push(window.content);
            from = window.nextChar;
          }
        }
        return { ...file, content: texts.join('') };
      })();
    },
    statProjectFile: ([projectPath, relPath, accessToken], host) => {
      const target = fileTarget(projectPath, relPath, accessToken);
      return rpc(host, 'projectFs/stat', target);
    },
    writeProjectFile: ([projectPath, relPath, content, expectedContent, accessToken, encoding], host) => {
      const text = textFileContent(content, 'file content');
      const expected = textFileContent(expectedContent, 'expected file content');
      const fileEncoding = textFileEncoding(encoding);
      const target = fileTarget(projectPath, relPath, accessToken);
      return rpc(host, 'projectFs/writeText', {
        ...target,
        content: text,
        expectedContent: expected,
        ...(fileEncoding ? { encoding: fileEncoding } : {}),
      });
    },
    createProjectEntry: ([projectPath, relDir, name, dir], host) => {
      const root = requiredString(projectPath, 'projectPath');
      const entryName = requiredString(name, 'name');
      return void_(
        rpc(host, 'projectFs/create', {
          root,
          relDir: typeof relDir === 'string' ? relDir : '',
          name: entryName,
          directory: dir === true,
        })
      );
    },
    renameProjectEntry: ([projectPath, relPath, newName], host) => {
      const root = requiredString(projectPath, 'projectPath');
      const rel = requiredString(relPath, 'relPath');
      const name = requiredString(newName, 'newName');
      return void_(rpc(host, 'projectFs/rename', { root, rel, newName: name }));
    },
    moveProjectEntry: ([projectPath, relPath, targetDirRel], host) => {
      const root = requiredString(projectPath, 'projectPath');
      const rel = requiredString(relPath, 'relPath');
      return void_(
        rpc(host, 'projectFs/move', { root, rel, targetDirRel: typeof targetDirRel === 'string' ? targetDirRel : '' })
      );
    },
    copyProjectEntry: ([projectPath, relPath, targetDirRel], host) => {
      const root = requiredString(projectPath, 'projectPath');
      const rel = requiredString(relPath, 'relPath');
      return rpc(host, 'projectFs/copy', {
        root,
        rel,
        targetDirRel: typeof targetDirRel === 'string' ? targetDirRel : '',
      });
    },
    // The OS trash is the PC window's: the core confines the path, then asks the window.
    trashProjectEntry: ([projectPath, relPath], host) => {
      const root = requiredString(projectPath, 'projectPath');
      const rel = requiredString(relPath, 'relPath');
      return void_(rpc(host, 'projectFs/trash', { root, rel, viaHost: true }));
    },
    // ── a paired phone's downloads: a grant that expires, then the transfer it is consumed into ──
    fileDownloadAuthorize: ([request], host) => authorizeDownload(host, request),
    fileDownloadBegin: ([grantId], host) =>
      rpc(host, 'transfer/redeemGrant', { grantId: downloadId(grantId, 'grant id') }),
    fileDownloadRange: ([transferId, offset, length, version], host) =>
      readDownloadRange(host, downloadRange(transferId, offset, length, version)),
    fileDownloadFinish: ([transferId], host) =>
      rpc(host, 'transfer/finishRead', { transferId: downloadId(transferId, 'transfer id') }),
    fileDownloadAbort: ([id], host) =>
      rpc(host, 'transfer/endRead', { transferId: downloadId(id, 'download id') }).then(
        (answer) => (answer as { ended: boolean }).ended
      ),
    // ── the editor's own storage ──
    readEditorSettings: ([projectPath, relPath, workspaceFile], host) => {
      const root = requiredString(projectPath, 'projectPath');
      const workspace = typeof workspaceFile === 'string' && workspaceFile.trim() ? workspaceFile : undefined;
      const rel = requiredString(relPath, 'relPath', 4_096);
      return rpc(host, 'projectFs/readEditorSettings', {
        root,
        rel,
        ...(workspace === undefined ? {} : { workspaceFile: workspace }),
      });
    },
    readEditorBackup: ([projectPath, relPath, accessToken], host) => {
      const target = fileTarget(projectPath, relPath, accessToken);
      return (async () => {
        const path = await entryPath(host, target);
        return rpc(host, 'projectFs/backup/read', { sourcePath: path });
      })();
    },
    writeEditorBackup: ([projectPath, relPath, content, expectedContent, accessToken], host) => {
      const target = fileTarget(projectPath, relPath, accessToken);
      const text = textFileContent(content, 'file content');
      const expected = textFileContent(expectedContent, 'expected file content');
      return (async () => {
        const path = await entryPath(host, target);
        return rpc(host, 'projectFs/backup/write', { sourcePath: path, content: text, expectedContent: expected });
      })();
    },
    deleteEditorBackup: ([projectPath, relPath, accessToken], host) => {
      const target = fileTarget(projectPath, relPath, accessToken);
      return (async () => {
        const path = await entryPath(host, target);
        await rpc(host, 'projectFs/backup/delete', { sourcePath: path });
        return null;
      })();
    },
    codeGraphQuery: ([projectPath, mode, symbol], host) => {
      if (mode !== 'definition' && mode !== 'references' && mode !== 'outline') throw new TypeError('mode is invalid.');
      const path = requiredString(projectPath, 'projectPath');
      const query = requiredString(symbol, 'symbol');
      const former = FORMER_CODE_GRAPH_MODES[mode];
      return rpc(host, 'project/codeGraph', { path, mode, query }).catch((error: unknown) => {
        if (!former || !refusedCodeGraphMode(error)) throw error;
        return rpc(host, 'project/codeGraph', { path, mode: former, query });
      });
    },
    // ── search ──
    searchWorkspaceText: ([projectPath, rawOptions], host) => {
      const root = requiredString(projectPath, 'projectPath');
      const options = workspaceSearchOptions(rawOptions);
      return rpc(host, 'projectFs/searchText', { root, options });
    },
    replaceWorkspaceText: ([projectPath, rawOptions, replacement, relPaths], host) => {
      const root = requiredString(projectPath, 'projectPath');
      if (typeof replacement !== 'string' || replacement.length > 1_000_000)
        throw new TypeError('Replacement text is invalid.');
      // An optional argument the page left out arrives as the relay's JSON wrote it (`null`): at this boundary it is omitted (the fix of
      // Node's relay method, node-fix-relay-optional-args.patch).
      const files = relPaths == null ? undefined : relativePaths(relPaths);
      const options = workspaceSearchOptions(rawOptions);
      return rpc(host, 'projectFs/replaceText', { root, options, replacement, ...(files ? { relPaths: files } : {}) });
    },
    searchProjectFiles: (params, host) => {
      const [project, query, limit, includeIgnored, includeDirectories] = params;
      if (typeof query !== 'string' || query.length > 1_024) throw new TypeError('query is invalid.');
      const root = requiredString(project, 'projectIdOrWorkspaceId');
      // A limit the page left out arrives as `null` and is omitted here, as in Node's fixed relay method (the shared check refuses `null`).
      const count = fileSearchLimit(limit ?? undefined);
      return searchFiles(host, root, query, count, includeIgnored === true, includeDirectories === true);
    },
    // ── the language servers ──
    lspDocument: ([rawInput], host) => {
      const input = lspDocumentInput(rawInput);
      return rpc(host, 'lsp/document', { projectPath: input.projectPath, root: input.projectPath, document: input });
    },
    lspRequest: ([rawInput], host) => {
      const input = lspRequestInput(rawInput);
      return rpc(host, 'lsp/request', {
        projectPath: input.projectPath,
        root: input.projectPath,
        request: { relPath: input.relPath, languageId: input.languageId, method: input.method, params: input.params },
      });
    },
    lspApplyWorkspaceEdit: ([projectPath, rawWrites], host) => {
      const root = requiredString(projectPath, 'projectPath');
      const files = workspaceTextWrites(rawWrites);
      return void_(rpc(host, 'projectFs/writeTextBatch', { root, files }));
    },
    // ── previews ──
    previewProjectFile: ([projectPath, relPath, accessToken, options], host) => {
      const target = fileTarget(projectPath, relPath, accessToken);
      const { fit } = record(options);
      return rpc(host, 'projectFs/previewFile', { ...target, ...(fit ? { fit } : {}) });
    },
    // An HTML page for the phone to build: its text, and many of the files it names. An older host refuses the file's type.
    previewProjectPage: ([projectPath, relPath, accessToken, options], host) =>
      rpc(host, 'projectFs/previewFile', { ...fileTarget(projectPath, relPath, accessToken), page: record(options) }),
    previewProjectPageFiles: ([projectPath, relPath, accessToken, assets, room], host) =>
      rpc(host, 'projectFs/previewFile', {
        ...fileTarget(projectPath, relPath, accessToken),
        page: { assets, room },
      }),
    previewProjectFileRange: ([projectPath, relPath, accessToken, offset, length], host) => {
      // Arguments are checked before any path work.
      if (typeof offset !== 'number' || !Number.isSafeInteger(offset) || offset < 0)
        throw new TypeError('offset is invalid.');
      if (typeof length !== 'number' || !Number.isSafeInteger(length) || length < 1 || length > 4 * 1024 * 1024) {
        throw new TypeError('length is invalid.');
      }
      const target = fileTarget(projectPath, relPath, accessToken);
      return readPreviewRange(host, target, offset, length);
    },
    previewDocumentPages: ([projectPath, relPath, accessToken, options], host) => {
      const target = fileTarget(projectPath, relPath, accessToken);
      const request =
        options && typeof options === 'object'
          ? (options as { pages?: unknown; maxWidth?: unknown; password?: unknown })
          : {};
      return (async () => {
        // A one-file permission names a file outside every project: the conversion runs on that file's own folder.
        const place =
          target.accessToken === undefined ? { root: target.root, rel: target.rel } : await grantedPlace(host, target);
        return rpc(host, 'document/previewPages', {
          ...place,
          options:
            request.password === undefined
              ? { pages: request.pages, maxWidth: request.maxWidth }
              : { pages: request.pages, maxWidth: request.maxWidth, password: request.password },
        });
      })();
    },
    captureFileSnapshot: ([projectPath, relPath, accessToken], host) => {
      const target = fileTarget(projectPath, relPath, accessToken);
      return rpc(host, 'projectFs/captureSnapshot', target);
    },
    localPageUrl: ([projectPath, relPath, accessToken], host) => {
      const target = fileTarget(projectPath, relPath, accessToken);
      return rpc(host, 'projectFs/localPageUrl', target);
    },
  },
};
