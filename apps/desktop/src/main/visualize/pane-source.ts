/**
 * A pane file read for the source view, opened in its app, or copied where the user saves it: the very file its tab opened.
 */
import { randomBytes } from 'node:crypto';
import { constants } from 'node:fs';
import { copyFile, open as openFileHandle, realpath, rename, rm } from 'node:fs/promises';
import { dirname, join } from 'node:path';

import { MAX_VISUALIZE_SOURCE_BYTES, type VisualizePaneText } from '../../shared/visualize';
import { leadsToItself } from '../file-preview';
import type { FileTarget } from './tab-state';
import { isFileMissing, TargetNotFoundError } from './targets';

type PaneFile = Pick<FileTarget, 'path' | 'target'>;

/** The file of `target`, whose path was resolved inside its root when the tab opened it; refused once a link stands in that path. */
export async function openedFile(target: PaneFile): Promise<string> {
  const same = await leadsToItself(target.path).catch((error) => {
    throw isFileMissing(error) ? new TargetNotFoundError(target.target) : error;
  });
  if (!same) throw new Error(`target now leads to another file: ${target.target}`);
  return target.path;
}

/** Copies the file of `target` to `destination` on disk. What stands there is replaced once the copy is whole. */
export async function copyPaneFile(target: PaneFile, destination: string): Promise<void> {
  const file = await openedFile(target);
  if ((await realpath(destination).catch(() => '')) === file) return;
  // A short name (a long one could pass the file system's limit) with no leading dot, which Windows cloud folders refuse.
  const copy = join(dirname(destination), `mixdog-tmp-${randomBytes(8).toString('hex')}`);
  try {
    await copyFile(file, copy, constants.COPYFILE_EXCL);
    await rename(copy, destination);
  } catch (error) {
    await rm(copy, { force: true }).catch(() => undefined);
    throw error;
  }
}

/** The text of `target` as read now (capped). */
export async function readPaneSource(target: PaneFile): Promise<VisualizePaneText> {
  const file = await openedFile(target);
  const handle = await openFileHandle(file, 'r');
  try {
    const size = (await handle.stat()).size;
    const buffer = Buffer.alloc(Math.min(size, MAX_VISUALIZE_SOURCE_BYTES));
    const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
    return { text: buffer.subarray(0, bytesRead).toString('utf8'), truncated: size > MAX_VISUALIZE_SOURCE_BYTES };
  } finally {
    await handle.close();
  }
}
