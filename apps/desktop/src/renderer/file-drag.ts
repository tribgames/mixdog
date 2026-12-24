import type { DesktopApi, DesktopLocalPathEntry } from '../shared/contract';
import { localFileMimeTypeForPath } from '../shared/local-files';
import { MAX_PROMPT_FILE_BYTES } from '../shared/prompt-limits';
import { rangeBytes } from './remote-file-range';

export const MIXDOG_PROJECT_PATHS_MIME = 'application/x-mixdog-project-paths';
export const MIXDOG_ABSOLUTE_PATHS_MIME = 'application/x-mixdog-folder-paths';

type MixdogFileDragPayload =
  | { kind: 'project'; projectPath: string; paths: string[] }
  | { kind: 'absolute'; paths: string[] };

function transferTypes(transfer: DataTransfer): string[] {
  return Array.from(transfer.types ?? []);
}

function cleanStringPaths(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return [
    ...new Set(
      value
        .map(String)
        .map((path) => path.trim())
        .filter(Boolean)
    ),
  ].slice(0, 100);
}

function dataTransferHasPathPayload(transfer: DataTransfer): boolean {
  const types = transferTypes(transfer);
  return types.includes(MIXDOG_PROJECT_PATHS_MIME) || types.includes(MIXDOG_ABSOLUTE_PATHS_MIME);
}

export function dataTransferHasLocalFiles(transfer: DataTransfer): boolean {
  return transferTypes(transfer).includes('Files') || dataTransferHasPathPayload(transfer);
}

/** A mobile browser handing over an image from another app announces its MIME
 *  type instead of the "Files" marker and exposes the payload only as a file item. */
export function dataTransferHasDroppableFiles(transfer: DataTransfer): boolean {
  if (dataTransferHasLocalFiles(transfer)) return true;
  for (const item of Array.from(transfer.items ?? [])) {
    if (item.kind === 'file') return true;
  }
  return false;
}

/** A file-drop target's answer to the drag over it: it takes the drop, or it refuses the files held. */
export type FileDropState = 'zone' | 'invalid';

/** For a target that takes local paths (a terminal, a pane): OS files and path payloads are taken;
 *  files offered only as file items carry no path and are refused; a drag with no files is not its own. */
export function localPathDropState(transfer: DataTransfer): FileDropState | null {
  if (dataTransferHasLocalFiles(transfer)) return 'zone';
  return dataTransferHasDroppableFiles(transfer) ? 'invalid' : null;
}

/** Runs `left` when a drag leaves the window (a dragleave entering no element) and `ended` when it
 *  ends: a drop no target kept to itself, or a dragend. Returns the unsubscribe. */
export function onWindowDragExit(left: () => void, ended: () => void = left): () => void {
  const leave = (event: DragEvent) => {
    if (!event.relatedTarget) left();
  };
  window.addEventListener('dragleave', leave);
  window.addEventListener('drop', ended);
  window.addEventListener('dragend', ended);
  return () => {
    window.removeEventListener('dragleave', leave);
    window.removeEventListener('drop', ended);
    window.removeEventListener('dragend', ended);
  };
}

export function readFileDragPayload(transfer: DataTransfer): MixdogFileDragPayload | null {
  if (transferTypes(transfer).includes(MIXDOG_PROJECT_PATHS_MIME)) {
    try {
      const value = JSON.parse(transfer.getData(MIXDOG_PROJECT_PATHS_MIME) || '{}');
      const projectPath = String(value?.projectPath || '').trim();
      const paths = cleanStringPaths(value?.paths);
      if (projectPath && paths.length) return { kind: 'project', projectPath, paths };
    } catch {
      return null;
    }
  }
  if (transferTypes(transfer).includes(MIXDOG_ABSOLUTE_PATHS_MIME)) {
    try {
      const paths = cleanStringPaths(JSON.parse(transfer.getData(MIXDOG_ABSOLUTE_PATHS_MIME) || '[]'));
      if (paths.length) return { kind: 'absolute', paths };
    } catch {
      return null;
    }
  }
  return null;
}

function joinProjectPath(root: string, rel: string): string {
  const cleanRel = rel.replace(/\\/g, '/').replace(/^\/+/, '');
  if (!cleanRel || cleanRel.split('/').includes('..') || /^[A-Za-z]:/.test(cleanRel)) return '';
  const separator = root.includes('\\') ? '\\' : '/';
  return `${root.replace(/[\\/]+$/, '')}${separator}${cleanRel.replace(/\//g, separator)}`;
}

export function absolutePathsForDragPayload(payload: MixdogFileDragPayload | null): string[] {
  if (!payload) return [];
  if (payload.kind === 'absolute') return payload.paths;
  return payload.paths.map((path) => joinProjectPath(payload.projectPath, path)).filter(Boolean);
}

export function droppedLocalPaths(transfer: DataTransfer): string[] {
  const custom = absolutePathsForDragPayload(readFileDragPayload(transfer));
  const native = Array.from(transfer.files ?? [])
    .map((file) => window.mixdogDesktop?.folderPathForFile?.(file) || '')
    .filter(Boolean);
  return [...new Set([...custom, ...native])].slice(0, 100);
}

/** `onLeftOut` is told of each file kept to its path because `limit` files were read or it is too large to read;
 *  without it, one that is too large is an error as any failed read. */
export async function localFilesFromPaths(
  api: DesktopApi,
  paths: string[],
  limit = 8,
  onLeftOut?: (entry: DesktopLocalPathEntry, limit: 'count' | 'size') => void
): Promise<{
  files: File[];
  directories: DesktopLocalPathEntry[];
  errors: string[];
  sourcePaths: Map<File, string>;
  unattachedPaths: string[];
}> {
  const files: File[] = [];
  const directories: DesktopLocalPathEntry[] = [];
  const errors: string[] = [];
  const sourcePaths = new Map<File, string>();
  const unattachedPaths: string[] = [];
  if (!api.resolveLocalPaths || !api.readLocalFile || !paths.length) {
    return { files, directories, errors, sourcePaths, unattachedPaths: [...paths] };
  }
  let entries: DesktopLocalPathEntry[];
  try {
    entries = await api.resolveLocalPaths(paths);
  } catch (reason) {
    return {
      files,
      directories,
      errors: [reason instanceof Error ? reason.message : String(reason)],
      sourcePaths,
      unattachedPaths: [...paths],
    };
  }
  for (const entry of entries) {
    if (entry.dir) {
      directories.push(entry);
      continue;
    }
    if (files.length >= limit) {
      unattachedPaths.push(entry.absolutePath);
      onLeftOut?.(entry, 'count');
      continue;
    }
    if (onLeftOut && entry.size > MAX_PROMPT_FILE_BYTES) {
      unattachedPaths.push(entry.absolutePath);
      onLeftOut(entry, 'size');
      continue;
    }
    try {
      const loaded = await api.readLocalFile(entry.absolutePath);
      const bytes = rangeBytes(loaded.data);
      const file = new File([bytes as BlobPart], loaded.name, {
        type: loaded.mimeType || localFileMimeTypeForPath(loaded.name),
      });
      files.push(file);
      sourcePaths.set(file, entry.absolutePath);
    } catch (reason) {
      errors.push(reason instanceof Error ? reason.message : String(reason));
      unattachedPaths.push(entry.absolutePath);
    }
  }
  return { files, directories, errors, sourcePaths, unattachedPaths };
}

export async function materializeDroppedFiles(
  api: DesktopApi,
  transfer: DataTransfer,
  limit = 8
): Promise<{
  files: File[];
  directories: DesktopLocalPathEntry[];
  errors: string[];
}> {
  const native = Array.from(transfer.files ?? []).slice(0, limit);
  if (native.length) return { files: native, directories: [], errors: [] };
  return localFilesFromPaths(api, absolutePathsForDragPayload(readFileDragPayload(transfer)), limit);
}

function quoteTerminalPath(path: string): string {
  if (/^[A-Za-z]:[\\/]/.test(path) || path.includes('\\')) {
    return `"${path.replace(/"/g, '""')}"`;
  }
  return `'${path.replace(/'/g, "'\\''")}'`;
}

export function terminalPathText(paths: string[]): string {
  return paths.map(quoteTerminalPath).join(' ');
}
