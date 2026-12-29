import {
  FileDownloadError,
  fileDownloadErrorReason,
  FILE_DOWNLOAD_RANGES_IN_FLIGHT,
  FOLDER_ZIP_MAX_BYTES,
  FOLDER_ZIP_MAX_FILES,
  folderTooLargeCounts,
  readInOrder,
  type FileDownloadApi,
  type FileDownloadErrorReason,
  type FileDownloadGrant,
  type FileDownloadPurpose,
  type FileDownloadSource,
  type FileDownloadTransfer,
  type FolderLeftOut,
} from '../shared/file-downloads';
import { nativeAppInfo } from '../shared/native-app';
import { base64Encode } from '../shared/base64';
import {
  NATIVE_FILE_SAVE_MAX_CHUNK_BYTES,
  type NativeFileSaveCalls,
  type NativeFileSaveErrorCode,
} from '../shared/native-file-save';
import { caughtNotice, errorMessageText, type ScreenNotice } from './ErrorNotice';
import { pictureOriginal } from './fitted-picture';
import { t } from './i18n';
import { isRemoteCallTimeoutError } from './remote-call-deadline';
import {
  currentRemoteConnectionState,
  isRemoteConnectionInterruptedError,
  REMOTE_CONNECTION_READY_EVENT,
  subscribeRemoteConnectionState,
} from './remote-connection-state';
import { fileDownloadLaneUrl } from './remote-media-lane';
import { base64Bytes } from './studio-pane-support';

/** Largest file the browser fallback assembles in memory. */
export const BLOB_FALLBACK_MAX_BYTES = 32 * 1024 * 1024;
/** One Range request of the page's own lane read. */
export const LANE_WINDOW_BYTES = 4 * 1024 * 1024;

type NativeSaveMethod = Exclude<keyof NativeFileSaveCalls, 'getNativeCapabilities'>;
/** The shell's bridge narrowed to the save calls. */
export type NativeSaveCall = <M extends NativeSaveMethod>(
  method: M,
  args: NativeFileSaveCalls[M][0]
) => Promise<NativeFileSaveCalls[M][1]>;

/** Where this device can put a downloaded file. */
export type FileSaveSink = { kind: 'native'; call: NativeSaveCall } | { kind: 'browser' } | { kind: 'none' };

export type LaneProbe = 'ok' | 'changed' | 'unavailable';

/** What a browser did with the file it was handed. */
export type BrowserDelivery = 'saved' | 'shared' | 'dismissed';

export interface FileDownloadEnvironment {
  api: FileDownloadApi | undefined;
  /** Resolved once per page: the shell does not change under it. */
  sink(): Promise<FileSaveSink>;
  /** The lease's media-lane URL, or null when the lane cannot serve it. */
  laneUrl(transfer: FileDownloadTransfer): string | null;
  /** Confirms the lane serves `url` before the browser is sent there:
   *  `changed` when the worker reports the file moved on (412). */
  probeLane(url: string): Promise<LaneProbe>;
  /** Bytes `offset..offset+length` of a lane URL (a Range request the worker
   *  answers); rejects `changed` when the worker reports the file moved on. */
  readLane(url: string, offset: number, length: number, signal: AbortSignal): Promise<ArrayBuffer>;
  /** Hands a lane URL or an assembled file to the browser. A share sheet still open when `signal` aborts saves nothing more. */
  deliver(
    target: { url: string } | { blob: Blob },
    transfer: FileDownloadTransfer,
    signal: AbortSignal
  ): Promise<BrowserDelivery>;
  /** The count of the connection's completed (re)connects so far, taken as a
   *  read goes out. Absent: 0. */
  connectionMark?(): number;
  /** After a failed read sent at `since`: resolves true once the connection
   *  has come back since then (at once when it already has), false at once
   *  when there is no connection to wait for or, unless `dropped`, the link
   *  never went down. Absent: never waits. */
  reconnected?(signal: AbortSignal, since: number, dropped: boolean): Promise<boolean>;
  /** The share sheet for an assembled file, offered again from the download
   *  row (a fresh tap, after a long read lost the user activation); null when
   *  this browser cannot share files. */
  shareLater?(blob: Blob, transfer: FileDownloadTransfer): (() => Promise<NativeShareResult>) | null;
}

export type FileDownloadPhase = 'preparing' | 'downloading' | 'saving' | 'sharing';

export interface FileDownloadProgress {
  phase: FileDownloadPhase;
  /** '' until the host named the file. */
  name: string;
  received: number;
  total: number;
}

/** One native share sheet: `expired` when the finished handle is gone. */
export type NativeShareResult = 'shared' | 'dismissed' | 'share-failed' | 'expired';

export interface FileDownloadOutcome {
  name: string;
  size: number;
  destination: 'native' | 'lane' | 'blob';
  /** `started`: the browser downloads from the lane on its own.
   *  `share-failed`: the native share sheet failed.
   *  `saved-before-cancel`: the user cancelled, but the native shell had
   *  already kept the file on the device (nothing was shared). */
  result: 'saved' | 'shared' | 'dismissed' | 'started' | 'share-failed' | 'saved-before-cancel';
  /** Native only: the file stays on the device without sharing it. */
  persisted?: boolean;
  /** Native only: the share sheet again, for the finished file. */
  shareAgain?: () => Promise<NativeShareResult>;
  /** A folder zip only: the files it left out. */
  leftOut?: FolderLeftOut;
}

/** Why this device could not save, as opposed to the host refusing. */
export type FileSaveFailureReason = 'no-sink' | 'browser-too-large' | 'storage' | 'permission' | 'device';

export class FileSaveError extends Error {
  readonly reason: FileSaveFailureReason;

  constructor(reason: FileSaveFailureReason, detail = '') {
    super(detail || reason);
    this.name = 'FileSaveError';
    this.reason = reason;
  }
}

/** The user cancelled (our cancel, or dismissing the save location UI). */
export class FileDownloadCancelledError extends Error {
  constructor() {
    super('cancelled');
    this.name = 'FileDownloadCancelledError';
  }
}

export type FileDownloadSupport =
  { state: 'ready'; native: boolean } | { state: 'blocked'; reason: 'host-too-old' | 'no-sink' };

/** Whether a download can run here: the host must serve them and this device
 *  must have somewhere to put the bytes. */
export async function fileDownloadSupport(env: FileDownloadEnvironment): Promise<FileDownloadSupport> {
  if (!env.api?.available()) return { state: 'blocked', reason: 'host-too-old' };
  const sink = await env.sink();
  if (sink.kind === 'none') return { state: 'blocked', reason: 'no-sink' };
  return { state: 'ready', native: sink.kind === 'native' };
}

/** Translated message of a host refusal. */
export function fileDownloadReasonMessage(reason: FileDownloadErrorReason): string {
  switch (reason) {
    case 'not-linked':
      return t('Only files this conversation links can be downloaded.');
    case 'outside-project':
      return t("The file is outside the conversation's Project.");
    case 'sensitive':
      return t('This file can hold credentials or secrets and cannot be downloaded.');
    case 'too-large':
      return t('Files larger than 256 MB cannot be downloaded.');
    case 'folder-too-large':
      return t('This folder is too large to zip (up to 64 MB and 2,000 files). Download files from it one by one.');
    case 'changed':
      return t('The file changed on the PC during the download. Try again.');
    case 'expired':
      return t('The download expired. Try again.');
    case 'host-too-old':
      return t('Update Mixdog on the PC to download its files.');
    case 'not-found':
      return t('The file no longer exists on the PC.');
    case 'not-a-file':
      return t('Only files can be downloaded, not folders or devices.');
    case 'busy':
      return t('Too many downloads are running. Wait for one to finish.');
    case 'unavailable':
      return t('This conversation is not available on the PC.');
  }
}

/** Translated message of a device-side save failure. */
export function fileSaveFailureMessage(reason: FileSaveFailureReason): string {
  switch (reason) {
    case 'no-sink':
      return t('Update the Mixdog app on this device to save files from the PC.');
    case 'browser-too-large':
      return t(
        'This file is too large to download in this browser. Update Mixdog on the PC and on this device to download it.'
      );
    case 'storage':
      return t('This device ran out of space or could not write the file.');
    case 'permission':
      return t('This device did not allow saving the file there.');
    case 'device':
      return t('Saving the file on this device failed.');
  }
}

/** The message a failed download shows. */
export function fileDownloadFailureMessage(error: unknown): string {
  return fileDownloadFailureWording(error) || errorMessageText(error);
}

/** A failed download as a notice: its known cause in the UI language, else
 *  the raw failure headed by `failed`. */
export function fileDownloadFailureNotice(error: unknown, failed: string): ScreenNotice {
  return fileDownloadFailureWording(error) || caughtNotice(error, failed);
}

/** A known download failure in the UI language; '' for any other. */
function fileDownloadFailureWording(error: unknown): string {
  const reason = fileDownloadErrorReason(error);
  if (reason === 'folder-too-large') {
    // The host states what it counted; an older host's wording has no counts.
    const counts = folderTooLargeCounts(error instanceof Error ? error.message : '');
    if (counts) {
      return t(
        'This folder is too large to zip: {{files}} files and {{size}} after leaving out ignored files (limit {{maxFiles}} files and {{maxSize}}). Pick a subfolder to download instead.',
        {
          ...counts,
          maxFiles: FOLDER_ZIP_MAX_FILES.toLocaleString('en-US'),
          maxSize: `${FOLDER_ZIP_MAX_BYTES / (1024 * 1024)} MB`,
        }
      );
    }
  }
  if (reason) return fileDownloadReasonMessage(reason);
  if (error instanceof FileSaveError) return fileSaveFailureMessage(error.reason);
  return '';
}

/** Bytes per second over the samples (oldest first), or null before two. */
export function transferRate(samples: readonly { at: number; bytes: number }[]): number | null {
  if (samples.length < 2) return null;
  const first = samples[0];
  const last = samples[samples.length - 1];
  const elapsed = last.at - first.at;
  return elapsed > 0 ? ((last.bytes - first.bytes) * 1000) / elapsed : null;
}

/** Milliseconds left at `rate`, or null without a usable rate. */
export function remainingMs(rate: number | null, received: number, total: number): number | null {
  if (!rate || rate <= 0 || total <= received) return null;
  return ((total - received) / rate) * 1000;
}

const noop = () => {};

/** `promise`, rejected as cancelled the moment `signal` aborts. A value that
 *  still arrives after the cancel goes to `release` (a grant or lease that
 *  must not outlive it). */
function abortable<T>(promise: Promise<T>, signal: AbortSignal, release?: (value: T) => void): Promise<T> {
  if (signal.aborted) {
    if (release) promise.then(release, noop);
    return Promise.reject(new FileDownloadCancelledError());
  }
  return new Promise<T>((resolve, reject) => {
    const cancel = () => {
      if (release) promise.then(release, noop);
      reject(new FileDownloadCancelledError());
    };
    signal.addEventListener('abort', cancel, { once: true });
    promise.then(
      (value) => {
        signal.removeEventListener('abort', cancel);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener('abort', cancel);
        reject(error);
      }
    );
  });
}

function nativeFailure(code: NativeFileSaveErrorCode): Error {
  if (code === 'cancelled') return new FileDownloadCancelledError();
  if (code === 'too-large') return new FileDownloadError('too-large', 'The file is too large for this device.');
  if (code === 'storage' || code === 'permission') return new FileSaveError(code);
  return new FileSaveError('device', code);
}

/** One native save call; an absent answer means the shell lost the sink. */
async function nativeStep<M extends NativeSaveMethod>(
  call: NativeSaveCall,
  method: M,
  args: NativeFileSaveCalls[M][0]
): Promise<Extract<NonNullable<NativeFileSaveCalls[M][1]>, { ok: true }>> {
  const reply = await call(method, args);
  if (!reply) throw new FileSaveError('no-sink');
  if (!reply.ok) throw nativeFailure(reply.error);
  return reply as Extract<NonNullable<NativeFileSaveCalls[M][1]>, { ok: true }>;
}

interface RunState {
  /** The lease to release over RPC when the run fails; null once finished or owned by the lane. */
  transferId: string | null;
  handle: string | null;
}

/** One range on its way to the sink: base64 from RPC (raw bytes when a binary-record session carried them so), raw bytes from the
 *  lane. */
interface RangeBytes {
  length: number;
  data: string | Uint8Array | ArrayBuffer;
}

/** Where the bytes come from: one transfer lease, read over its confirmed lane URL or over RPC. */
interface Lease {
  transfer: FileDownloadTransfer;
  lane: string | null;
}

/** Where the bytes go, strictly in file order. */
interface ByteSink {
  write(part: RangeBytes, offset: number): Promise<void>;
  /** Drops every byte written, for a restart from zero on `lease` (another file version, possibly of another size). */
  restart(lease: Lease): Promise<void>;
}

/** The range at `offset`, checked against the leased version. */
async function readRange(
  api: FileDownloadApi,
  transfer: FileDownloadTransfer,
  offset: number,
  length: number,
  signal: AbortSignal
): Promise<RangeBytes> {
  const chunk = await abortable(api.readRange(transfer.transferId, offset, length, transfer.version, signal), signal);
  const short = chunk.length < length && offset + chunk.length < transfer.size;
  if (chunk.version !== transfer.version || chunk.offset !== offset || chunk.length <= 0 || short) {
    throw new FileDownloadError('changed', 'The file changed on the host.');
  }
  return { length: chunk.length, data: chunk.data };
}

async function readLaneRange(
  env: FileDownloadEnvironment,
  url: string,
  offset: number,
  length: number,
  signal: AbortSignal
): Promise<RangeBytes> {
  const part = await abortable(env.readLane(url, offset, length, signal), signal);
  if (part.byteLength !== length) throw new FileDownloadError('changed', 'The file changed on the host.');
  return { length, data: part };
}

/** Bytes `from..size` of the lease into `take`, in order, with up to
 *  FILE_DOWNLOAD_RANGES_IN_FLIGHT ranges read ahead of the write. */
function pumpLease(
  env: FileDownloadEnvironment,
  api: FileDownloadApi,
  lease: Lease,
  from: number,
  rpcStep: number,
  signal: AbortSignal,
  take: (part: RangeBytes) => Promise<void>
): Promise<void> {
  const { transfer, lane } = lease;
  const step = Math.max(1, lane ? LANE_WINDOW_BYTES : rpcStep);
  return readInOrder(
    Math.ceil((transfer.size - from) / step),
    FILE_DOWNLOAD_RANGES_IN_FLIGHT,
    (index) => {
      const offset = from + index * step;
      const length = Math.min(step, transfer.size - offset);
      return lane ? readLaneRange(env, lane, offset, length, signal) : readRange(api, transfer, offset, length, signal);
    },
    take
  );
}

/** A lane read that did not complete: the worker unreachable, its body broken off (the media client closed with the connection),
 *  or its 502/503/504 (no window from the PC while the connection or its media client is gone). */
class LaneUnreachableError extends Error {
  constructor() {
    super('lane-unreachable');
    this.name = 'LaneUnreachableError';
  }
}

/** A browser download restarted on a lease of a file grown past BLOB_FALLBACK_MAX_BYTES: it goes on as a first start that size
 *  would (`lease`). */
class TooLargeToHoldError extends Error {
  readonly lease: Lease;

  constructor(lease: Lease) {
    super('too-large-to-hold');
    this.name = 'TooLargeToHoldError';
    this.lease = lease;
  }
}

/** A failure the same bytes can be asked for again after: the connection or
 *  an unanswered call. */
function resumable(error: unknown): boolean {
  return isRemoteConnectionInterruptedError(error) || isRemoteCallTimeoutError(error);
}

/** The lane URL of `transfer` once the worker confirmed it serves it, else null (RPC). */
async function confirmedLane(
  env: FileDownloadEnvironment,
  transfer: FileDownloadTransfer,
  signal: AbortSignal
): Promise<string | null> {
  const url = transfer.size > 0 ? env.laneUrl(transfer) : null;
  const probe = url ? await abortable(env.probeLane(url), signal) : 'unavailable';
  if (probe === 'changed') throw new FileDownloadError('changed', 'The file changed on the host.');
  return probe === 'ok' ? url : null;
}

/** Every byte of the lease into `sink`. A lost connection keeps what was
 *  written: once it is back the same lease is read on from there; a lease the
 *  PC ended is replaced by a new one, read on from the same offset when it is
 *  of the same version and size, else from zero. A file that changed starts
 *  over from zero on a new lease. Answers the lease that read the last byte. */
async function transferBytes(
  env: FileDownloadEnvironment,
  api: FileDownloadApi,
  first: Lease,
  options: {
    rpcStep: (transfer: FileDownloadTransfer) => number;
    signal: AbortSignal;
    sink: ByteSink;
    reopen: (previous: Lease) => Promise<Lease>;
    report: (received: number) => void;
  }
): Promise<Lease> {
  const { signal, sink } = options;
  let lease = first;
  let received = 0;
  // Why the next attempt first takes a new lease, and whether it first confirms the lane again.
  let renew: 'expired' | 'changed' | null = null;
  let relane = false;
  // Bytes written when the current lease replaced an ended one: ending again without one more byte, with no reconnect between, is final.
  let renewedAt: number | null = null;
  // A file that changes again after one start over is being written to: no consistent copy can be read.
  let restarted = false;
  // The lane URL set aside after a lane read broke off: the lease is read on over RPC, where a lost connection shows as one, and
  // the lane is taken again once the connection is back.
  let parked: string | null = null;
  for (;;) {
    const start = received;
    const mark = env.connectionMark?.() ?? 0;
    try {
      if (renew) {
        renewedAt = received;
        const next = await options.reopen(parked ? { ...lease, lane: parked } : lease);
        parked = null;
        if (
          renew === 'changed' ||
          next.transfer.version !== lease.transfer.version ||
          next.transfer.size !== lease.transfer.size
        ) {
          if (restarted) throw new FileDownloadError('changed', 'The file changed on the host.');
          restarted = true;
          await sink.restart(next);
          received = 0;
          options.report(0);
        }
        lease = next;
        renew = null;
        relane = false;
        renewedAt = received;
      }
      // The session's lane key may have changed with the connection.
      if (relane && lease.lane) lease = { ...lease, lane: await confirmedLane(env, lease.transfer, signal) };
      relane = false;
      await pumpLease(env, api, lease, received, options.rpcStep(lease.transfer), signal, async (part) => {
        await sink.write(part, received);
        received += part.length;
        options.report(received);
      });
      return lease;
    } catch (error) {
      if (signal.aborted) throw error;
      const reason = fileDownloadErrorReason(error);
      if (reason === 'expired' || reason === 'changed') {
        if (renewedAt === received) throw error;
        renew = reason;
        continue;
      }
      if (error instanceof LaneUnreachableError && lease.lane) {
        parked = lease.lane;
        lease = { ...lease, lane: null };
        continue;
      }
      if (!resumable(error)) throw error;
      const dropped = isRemoteConnectionInterruptedError(error);
      const waited = await abortable(env.reconnected?.(signal, mark, dropped) ?? Promise.resolve(false), signal);
      // A lost connection with none to wait for, or a call that was only late with nothing gained since the last try, is final.
      if (!waited && (dropped || received === start)) throw error;
      if (waited) {
        renewedAt = null;
        if (parked) lease = { ...lease, lane: parked };
        parked = null;
      }
      relane = true;
    }
  }
}

/** The native sink's writes: each part as base64 of at most NATIVE_FILE_SAVE_MAX_CHUNK_BYTES, the next only after the ack. */
function nativeSink(
  call: NativeSaveCall,
  begin: (transfer: FileDownloadTransfer) => Promise<string>,
  state: RunState,
  signal: AbortSignal
): ByteSink {
  const writeOne = async (data: string, offset: number, length: number) => {
    const handle = state.handle as string;
    const ack = await abortable(nativeStep(call, 'fileSaveWrite', { handle, offset, data }), signal);
    if (ack.written !== offset + length) throw new FileSaveError('device', 'offset-mismatch');
  };
  return {
    async write(part, offset) {
      if (typeof part.data === 'string') return writeOne(part.data, offset, part.length);
      const bytes = part.data instanceof Uint8Array ? part.data : new Uint8Array(part.data);
      for (let at = 0; at < bytes.length; at += NATIVE_FILE_SAVE_MAX_CHUNK_BYTES) {
        const piece = bytes.subarray(at, at + NATIVE_FILE_SAVE_MAX_CHUNK_BYTES);
        await writeOne(base64Encode(piece), offset + at, piece.length);
      }
    },
    async restart(lease) {
      if (state.handle) void call('fileSaveAbort', { handle: state.handle }).catch(noop);
      state.handle = null;
      state.handle = await begin(lease.transfer);
    },
  };
}

/** Native sink: ranges read ahead, written in order after each ack. */
async function saveNatively(
  env: FileDownloadEnvironment,
  api: FileDownloadApi,
  call: NativeSaveCall,
  first: Lease,
  purpose: FileDownloadPurpose,
  state: RunState,
  signal: AbortSignal,
  reopen: (previous: Lease) => Promise<Lease>,
  report: (progress: Omit<FileDownloadProgress, 'name' | 'total'>) => void
): Promise<Pick<FileDownloadOutcome, 'result' | 'persisted' | 'shareAgain'>> {
  const begin = async (transfer: FileDownloadTransfer) =>
    (
      await abortable(
        nativeStep(call, 'fileSaveBegin', { name: transfer.name, mime: transfer.mime, size: transfer.size, purpose }),
        signal,
        (value) => void call('fileSaveAbort', { handle: value.handle }).catch(noop)
      )
    ).handle;
  state.handle = await begin(first.transfer);
  const last = await transferBytes(env, api, first, {
    rpcStep: (transfer) => Math.min(transfer.rangeMaxBytes, NATIVE_FILE_SAVE_MAX_CHUNK_BYTES),
    signal,
    sink: nativeSink(call, begin, state, signal),
    reopen,
    report: (received) => report({ phase: 'downloading', received }),
  });
  const { size } = last.transfer;
  report({ phase: 'saving', received: size });
  await abortable(api.finish(last.transfer.transferId), signal);
  state.transferId = null;
  const handle = state.handle as string;
  // Not raced against the cancel: once the shell publishes, the file may be
  // on the device whatever was pressed meanwhile, so the cancel is honored
  // below, from what the shell answered.
  const finished = await nativeStep(call, 'fileSaveFinish', { handle, size });
  state.handle = null;
  // Older shells do not say, and they kept the file.
  const persisted = finished.persisted !== false;
  if (signal.aborted) {
    if (persisted) return { result: 'saved-before-cancel', persisted };
    throw new FileDownloadCancelledError();
  }
  report({ phase: 'sharing', received: size });
  const shared = await shareNatively(call, handle);
  return {
    result: shared === 'expired' ? 'share-failed' : shared,
    persisted,
    shareAgain: () => shareNatively(call, handle),
  };
}

/** The OS share sheet for a finished native file; a dismissed sheet is the
 *  user's choice, not a failure. */
async function shareNatively(call: NativeSaveCall, handle: string): Promise<NativeShareResult> {
  try {
    const shared = await nativeStep(call, 'fileSaveShare', { handle });
    return shared.shared ? 'shared' : 'dismissed';
  } catch (error) {
    if (error instanceof FileDownloadCancelledError) return 'dismissed';
    // nativeFailure keeps the shell's code as the message of a `device` failure.
    return error instanceof FileSaveError && error.message === 'unknown-handle' ? 'expired' : 'share-failed';
  }
}

/** Downloads one host file to this device. Rejects FileDownloadCancelledError
 *  when the user cancelled; anything else is a failure to show. */
export async function runFileDownload(
  env: FileDownloadEnvironment,
  source: FileDownloadSource,
  options: { signal: AbortSignal; onProgress?: (progress: FileDownloadProgress) => void }
): Promise<FileDownloadOutcome> {
  const { signal, onProgress } = options;
  const api = env.api;
  if (!api?.available()) throw new FileDownloadError('host-too-old', 'The host does not serve downloads.');
  const sink = await abortable(env.sink(), signal);
  if (sink.kind === 'none') throw new FileSaveError('no-sink');
  const purpose: FileDownloadPurpose = sink.kind === 'native' ? 'share' : 'save';
  let name = '';
  let total = 0;
  const report = (progress: Omit<FileDownloadProgress, 'name' | 'total'>) => onProgress?.({ ...progress, name, total });
  report({ phase: 'preparing', received: 0 });
  // The lease to finish or release over RPC; one whose lane URL the browser downloads on its own is the browser's, and is neither.
  const state: RunState = { transferId: null, handle: null };
  const open = async (): Promise<{ grant: FileDownloadGrant; transfer: FileDownloadTransfer }> => {
    const grant = await abortable(
      api.authorize({ source, purpose }),
      signal,
      (value) => void api.abort(value.grantId).catch(noop)
    );
    name = grant.name;
    total = grant.size;
    report({ phase: 'preparing', received: 0 });
    const transfer = await abortable(
      api.begin(grant.grantId),
      signal,
      (value) => void api.abort(value.transferId).catch(noop)
    );
    state.transferId = transfer.transferId;
    name = transfer.name;
    total = transfer.size;
    return { grant, transfer };
  };
  // The PC ended or replaced the previous lease: it is not released here (only a cancel releases a lease).
  const reopen = async (previous: Lease): Promise<Lease> => {
    state.transferId = null;
    const { transfer } = await open();
    return { transfer, lane: previous.lane ? await confirmedLane(env, transfer, signal) : null };
  };
  try {
    const { grant, transfer } = await open();
    const outcome = (destination: FileDownloadOutcome['destination'], result: FileDownloadOutcome['result']) => ({
      name,
      size: total,
      destination,
      result,
      ...(grant.leftOut ? { leftOut: grant.leftOut } : {}),
    });
    // The lane is used only once the worker answered for this lease (an older
    // relay, an ended lease or a failed stream answer 404/502); otherwise the
    // same lease is read over RPC.
    const lane = await confirmedLane(env, transfer, signal);
    if (sink.kind === 'native') {
      const saved = await saveNatively(env, api, sink.call, { transfer, lane }, purpose, state, signal, reopen, report);
      return { ...outcome('native', saved.result), ...saved };
    }
    // Too large to hold: the browser downloads the lane URL on its own.
    const handOff = async (lease: Lease): Promise<FileDownloadOutcome> => {
      if (!lease.lane) throw new FileSaveError('browser-too-large');
      report({ phase: 'saving', received: 0 });
      await env.deliver({ url: lease.lane }, lease.transfer, signal);
      state.transferId = null; // the browser now owns the lease
      return outcome('lane', 'started');
    };
    if (transfer.size > BLOB_FALLBACK_MAX_BYTES) return await handOff({ transfer, lane });
    // Read by the page itself, so progress, errors and the share sheet stay
    // here instead of depending on how the browser treats a worker download.
    const parts: BlobPart[] = [];
    let last: Lease;
    try {
      last = await transferBytes(
        env,
        api,
        { transfer, lane },
        {
          rpcStep: (leased) => leased.rangeMaxBytes,
          signal,
          sink: {
            async write(part) {
              parts.push(typeof part.data === 'string' ? base64Bytes(part.data) : (part.data as BlobPart));
            },
            async restart(next) {
              if (next.transfer.size > BLOB_FALLBACK_MAX_BYTES) throw new TooLargeToHoldError(next);
              parts.length = 0;
            },
          },
          reopen,
          report: (received) => report({ phase: 'downloading', received }),
        }
      );
    } catch (error) {
      if (error instanceof TooLargeToHoldError) return await handOff(error.lease);
      throw error;
    }
    await abortable(api.finish(last.transfer.transferId), signal);
    state.transferId = null;
    const blob = new Blob(parts, { type: last.transfer.mime });
    report({ phase: 'saving', received: total });
    // No page can close a share sheet: a cancel ends the wait for it.
    const delivered = await abortable(env.deliver({ blob }, last.transfer, signal), signal);
    const shareAgain = delivered === 'shared' ? null : (env.shareLater?.(blob, last.transfer) ?? null);
    return { ...outcome('blob', delivered), ...(shareAgain ? { shareAgain } : {}) };
  } catch (error) {
    const call = sink.kind === 'native' ? sink.call : null;
    if (state.handle && call) void call('fileSaveAbort', { handle: state.handle }).catch(noop);
    // A lease is never released because the connection dropped.
    if (state.transferId && (signal.aborted || !isRemoteConnectionInterruptedError(error))) {
      void api.abort(state.transferId).catch(noop);
    }
    throw signal.aborted ? new FileDownloadCancelledError() : error;
  }
}

function clickDownload(url: string, name?: string): void {
  const link = document.createElement('a');
  link.href = url;
  if (name !== undefined) link.download = name;
  link.rel = 'noopener';
  document.body.append(link);
  link.click();
  link.remove();
}

/** Browser hand-off: the share sheet where the device offers one for files
 *  (a dismissed sheet is the user's choice), else a download link. */
async function deliverInBrowser(
  target: { url: string } | { blob: Blob },
  transfer: Pick<FileDownloadTransfer, 'name' | 'mime'>,
  signal?: AbortSignal
): Promise<BrowserDelivery> {
  if ('url' in target) {
    // Navigate through the worker, which marks its streamed response as an attachment.
    // The download attribute can otherwise bypass the worker and request the URL from the relay.
    clickDownload(target.url);
    return 'saved';
  }
  const file = new File([target.blob], transfer.name, { type: transfer.mime });
  if (navigator.canShare?.({ files: [file] })) {
    try {
      await navigator.share({ files: [file] });
      return 'shared';
    } catch (reason) {
      if (signal?.aborted || (reason instanceof DOMException && reason.name === 'AbortError')) return 'dismissed';
      // Lost user activation (a slow read) and the like: the link still works.
    }
  }
  const href = URL.createObjectURL(file);
  clickDownload(href, transfer.name);
  window.setTimeout(() => URL.revokeObjectURL(href), 60_000);
  return 'saved';
}

/** One-byte range read of a lane URL through the service worker. */
async function probeLaneUrl(url: string): Promise<LaneProbe> {
  try {
    const response = await fetch(url, { headers: { Range: 'bytes=0-0' }, cache: 'no-store' });
    void response.body?.cancel().catch(noop);
    if (response.status === 412) return 'changed';
    return response.status === 206 ? 'ok' : 'unavailable';
  } catch {
    return 'unavailable';
  }
}

/** One Range window of a lane URL through the service worker. */
async function readLaneWindow(url: string, offset: number, length: number, signal: AbortSignal): Promise<ArrayBuffer> {
  const response = await fetch(url, {
    headers: { Range: `bytes=${offset}-${offset + length - 1}` },
    cache: 'no-store',
    signal,
  }).catch((error: unknown) => {
    throw signal.aborted ? error : new LaneUnreachableError();
  });
  if (response.status === 412) throw new FileDownloadError('changed', 'The file changed on the host.');
  if (response.status === 404 || response.status === 410) {
    throw new FileDownloadError('expired', 'This download is no longer available.');
  }
  if (response.status === 502 || response.status === 503 || response.status === 504) throw new LaneUnreachableError();
  // A 200 would be the whole file again, not this window.
  if (response.status !== 206) throw new FileSaveError('device', `lane-${response.status}`);
  return response.arrayBuffer().catch((error: unknown) => {
    throw signal.aborted ? error : new LaneUnreachableError();
  });
}

let connectionsReady = 0;
let countedWindow: Window | null = null;
let wasConnected = false;
const connectionWaiters = new Set<() => void>();

const connectionBack = (): void => {
  connectionsReady += 1;
  for (const wake of [...connectionWaiters]) wake();
};

/** How many times the remote shim's connection became usable again since the first download: each synced (re)connect, and each
 *  return to `connected`, which is all a session resumed on a new leg announces. */
function remoteConnectionMark(): number {
  if (countedWindow !== window) {
    countedWindow = window;
    wasConnected = currentRemoteConnectionState() === 'connected';
    window.addEventListener(REMOTE_CONNECTION_READY_EVENT, connectionBack);
    subscribeRemoteConnectionState(() => {
      const connected = currentRemoteConnectionState() === 'connected';
      if (connected && !wasConnected) connectionBack();
      wasConnected = connected;
    });
  }
  return connectionsReady;
}

/** Waits for the connection to become usable again after `since`. A
 *  dropped call waits for it even while the state still reads 'connected':
 *  the drop can be reported before the state moves on. */
function remoteReconnected(signal: AbortSignal, since: number, dropped: boolean): Promise<boolean> {
  const state = currentRemoteConnectionState();
  if (state === null) return Promise.resolve(false);
  if (remoteConnectionMark() !== since) return Promise.resolve(true);
  if (state === 'connected' && !dropped) return Promise.resolve(false);
  return new Promise((resolve) => {
    const done = () => {
      connectionWaiters.delete(done);
      signal.removeEventListener('abort', done);
      resolve(!signal.aborted);
    };
    connectionWaiters.add(done);
    signal.addEventListener('abort', done);
  });
}

/** The browser share sheet for `blob`, when this browser shares files. */
function browserShareLater(blob: Blob, transfer: Pick<FileDownloadTransfer, 'name' | 'mime'>) {
  const file = new File([blob], transfer.name, { type: transfer.mime });
  if (!navigator.canShare?.({ files: [file] })) return null;
  return async (): Promise<NativeShareResult> => {
    try {
      await navigator.share({ files: [file] });
      return 'shared';
    } catch (reason) {
      return reason instanceof DOMException && reason.name === 'AbortError' ? 'dismissed' : 'share-failed';
    }
  };
}

let sinkProbe: Promise<FileSaveSink> | null = null;

function cachedSink(): Promise<FileSaveSink> {
  sinkProbe ??= probeSink();
  return sinkProbe;
}

/** The phone app's native sink when its shell implements one; inside the app
 *  without it nothing can save (its WebView drops browser downloads); a
 *  plain browser saves through links. */
function probeSink(): Promise<FileSaveSink> {
  const info = nativeAppInfo();
  if (!info) {
    return Promise.resolve(typeof URL.createObjectURL === 'function' ? { kind: 'browser' } : { kind: 'none' });
  }
  const call = info.call;
  if (!call) return Promise.resolve({ kind: 'none' });
  return call('getNativeCapabilities').then(
    (capabilities): FileSaveSink =>
      capabilities?.fileSave === 1 ? { kind: 'native', call: call as unknown as NativeSaveCall } : { kind: 'none' },
    (): FileSaveSink => ({ kind: 'none' })
  );
}

/** What happened to bytes handed to this device: `saved` and `shared` are
 *  confirmed; `dismissed` is the user backing out of the sheet or dialog. */
export type DeviceSaveResult = BrowserDelivery;

/** Puts `blob` on this device through `sink`: the phone app's native save
 *  (chunked writes, then its share sheet), or a browser's share sheet / anchor
 *  download. Rejects when this device cannot save or the save failed. */
export async function saveBlobWithSink(
  sink: FileSaveSink,
  blob: Blob,
  name: string,
  deliver: typeof deliverInBrowser = deliverInBrowser
): Promise<DeviceSaveResult> {
  const mime = blob.type || 'application/octet-stream';
  if (sink.kind === 'none') throw new FileSaveError('no-sink');
  if (sink.kind === 'browser') return deliver({ blob }, { name, mime });
  const call = sink.call;
  let handle = '';
  let persisted = true;
  try {
    handle = (await nativeStep(call, 'fileSaveBegin', { name, mime, size: blob.size, purpose: 'share' })).handle;
    let written = 0;
    while (written < blob.size) {
      const end = Math.min(written + NATIVE_FILE_SAVE_MAX_CHUNK_BYTES, blob.size);
      const data = base64Encode(new Uint8Array(await blob.slice(written, end).arrayBuffer()));
      const ack = await nativeStep(call, 'fileSaveWrite', { handle, offset: written, data });
      if (ack.written !== end) throw new FileSaveError('device', 'offset-mismatch');
      written = end;
    }
    persisted = (await nativeStep(call, 'fileSaveFinish', { handle, size: blob.size })).persisted !== false;
  } catch (error) {
    if (handle) void call('fileSaveAbort', { handle }).catch(noop);
    if (error instanceof FileDownloadCancelledError) return 'dismissed';
    throw error;
  }
  const shared = await shareNatively(call, handle);
  if (shared === 'shared') return 'shared';
  if (persisted) return 'saved';
  if (shared === 'dismissed') return 'dismissed';
  throw new FileSaveError('device', 'share-failed');
}

/** The bytes behind a data: / blob: / http(s) URL, of a picture shown fitted those of its original. data: is decoded here (a
 *  page CSP may refuse fetch of it); the rest is fetched, and a failed fetch
 *  is an error rather than an empty file. */
export async function blobFromUrl(url: string): Promise<Blob> {
  const data = /^data:([^;,]*)((?:;[^;,]+)*),/i.exec(url);
  if (data) {
    const payload = url.slice(data[0].length);
    const mime = data[1] || 'application/octet-stream';
    if (/;base64/i.test(data[2])) return new Blob([base64Bytes(payload)], { type: mime });
    return new Blob([decodeURIComponent(payload)], { type: mime });
  }
  const original = pictureOriginal(url);
  if (original) return original.read();
  const response = await fetch(url);
  if (!response.ok) throw new FileSaveError('device', `fetch-${response.status}`);
  return response.blob();
}

/** Saves the bytes behind `url` as `name` on this device. */
export async function saveUrlOnDevice(url: string, name: string): Promise<DeviceSaveResult> {
  return saveBlobOnDevice(await blobFromUrl(url), name);
}

/** Saves `blob` as `name` on this device (see saveBlobWithSink). */
export function saveBlobOnDevice(blob: Blob, name: string): Promise<DeviceSaveResult> {
  return defaultFileDownloadEnvironment()
    .sink()
    .then((sink) => saveBlobWithSink(sink, blob, name));
}

/** Hands a finished Blob to the phone app's native save bridge when the shell
 *  has one (its WebView drops browser downloads, and the page CSP blocks
 *  fetching a blob: URL, so the bridge gets the Blob itself); otherwise the
 *  browser path. A lane URL has no Blob to hand over and stays with the browser. */
export async function deliverPreferNative(
  target: { url: string } | { blob: Blob },
  transfer: Pick<FileDownloadTransfer, 'name' | 'mime'>,
  deliver: typeof deliverInBrowser = deliverInBrowser
): Promise<BrowserDelivery> {
  if ('blob' in target) {
    const sink = await cachedSink();
    if (sink.kind === 'native') return saveBlobWithSink(sink, target.blob, transfer.name, deliver);
  }
  return deliver(target, transfer);
}

/** This page's download environment. */
export function defaultFileDownloadEnvironment(): FileDownloadEnvironment {
  return {
    api: window.mixdogDesktop?.fileDownloads,
    sink: cachedSink,
    laneUrl: fileDownloadLaneUrl,
    probeLane: probeLaneUrl,
    readLane: readLaneWindow,
    deliver: (target, transfer, signal) =>
      deliverPreferNative(target, transfer, (handed, named) => deliverInBrowser(handed, named, signal)),
    connectionMark: remoteConnectionMark,
    reconnected: remoteReconnected,
    shareLater: browserShareLater,
  };
}
