// The temp folders of attachments main hands to a viewer. A viewer or a restored preview tab may come back to one, so a
// folder goes at a start only once unused for a while, and never with anything in it that Mixdog did not write: a file
// edited in another program may be the only copy of that edit. One a program still holds (Windows refuses the delete)
// waits again.
import { createHash } from 'node:crypto';
import { mkdtemp, readdir, readFile, rm, rmdir, stat } from 'node:fs/promises';
import { join } from 'node:path';

import { isPidAliveOrUnknown } from '../../../../src/runtime/shared/pid-liveness.mjs';

const PREFIX = 'mixdog-attachments-';
// The pid spares a running instance's folders; earlier versions named theirs without one.
const FOLDER = /^mixdog-attachments-(?:(\d+)-)?[A-Za-z0-9]{6}$/;
// As long as the core keeps its scratch.
const UNUSED_MS = 7 * 24 * 60 * 60 * 1_000;

export function createAttachmentFolder(temp: string): Promise<string> {
  return mkdtemp(join(temp, `${PREFIX}${process.pid}-`));
}

/** When the folder last had a file written to it or one of its files was opened. */
async function lastUsed(folder: string): Promise<number> {
  // Not the folder's access time: listing it here would count as a use.
  let latest = (await stat(folder)).mtimeMs;
  for (const name of await readdir(folder)) {
    const file = await stat(join(folder, name));
    latest = Math.max(latest, file.mtimeMs, file.atimeMs);
  }
  return latest;
}

/** The folder's files, if each still holds the bytes its name was made from (ipc-source-control.ts), else null. */
async function untouchedFiles(folder: string): Promise<string[] | null> {
  const files: string[] = [];
  for (const entry of await readdir(folder, { withFileTypes: true })) {
    const digest = /-([0-9a-f]{16})\.[^.]+$/.exec(entry.name)?.[1];
    if (!digest || !entry.isFile()) return null;
    const file = join(folder, entry.name);
    const bytes = await readFile(file);
    if (createHash('sha256').update(bytes).digest('hex').slice(0, 16) !== digest) return null;
    files.push(file);
  }
  return files;
}

export async function removeStaleAttachmentFolders(temp: string): Promise<void> {
  for (const entry of await readdir(temp, { withFileTypes: true })) {
    const match = entry.isDirectory() ? FOLDER.exec(entry.name) : null;
    if (!match || (match[1] && isPidAliveOrUnknown(match[1]))) continue;
    const folder = join(temp, entry.name);
    // Another user's folder, or one gone meanwhile, is left alone.
    const used = await lastUsed(folder).catch(() => null);
    if (used === null || Date.now() - used < UNUSED_MS) continue;
    const files = await untouchedFiles(folder).catch(() => null);
    if (!files) continue;
    for (const file of files) await rm(file, { force: true }).catch(() => undefined);
    // Not recursive: whatever arrived meanwhile keeps the folder.
    await rmdir(folder).catch(() => undefined);
  }
}
