import { realpath, stat } from 'node:fs/promises';
import { fileExtension } from '../shared/file-extension';
import { filePreviewTypeForPath } from '../shared/file-preview';
import {
  isLocalWebPage,
  localFileOpener,
  requiresFileLaunchConfirmation,
  type FileLaunchConfirmation,
} from '../shared/local-files';

/** Documents, media, archives and web pages: the OS hands them to a viewer. */
const osOnlyShows = (path: string): boolean =>
  filePreviewTypeForPath(path) !== null || localFileOpener(path) === 'os' || isLocalWebPage(path);

// The Office formats that cannot hold macros.
const MACRO_FREE_DOCUMENTS: ReadonlySet<string> = new Set(['docx', 'dotx', 'xlsx', 'pptx']);

// Text no operating system runs. XML is not here: an app may act on what it names.
const PLAIN_TEXT: ReadonlySet<string> = new Set(['txt', 'md', 'csv', 'tsv', 'log', 'json']);

/** Whether a pressed link asks before `canonical`, the file it leads to, opens in another app: the link's author chose the
 *  file, so only a type that carries neither script nor macros goes without a question, and never one on a server the
 *  link's own path (`file`) does not name. */
export function pressedLinkAsks(file: string, canonical: string): boolean {
  const onServer = (path: string) => /^[\\/]{2}/.test(path);
  if (onServer(canonical) && !onServer(file)) return true;
  const extension = fileExtension(canonical);
  if (PLAIN_TEXT.has(extension)) return onServer(canonical);
  if (MACRO_FREE_DOCUMENTS.has(extension)) return false;
  return extension === 'svg' || filePreviewTypeForPath(canonical) === null;
}

/** The response is a request for renderer confirmation, never permission to
 *  execute. Re-resolve on acceptance so a changed symlink needs a new answer. */
export async function launchFile(
  file: string,
  openPath: (path: string) => Promise<string>,
  confirmedPath?: unknown,
  /** The caller offers this launch for any file: no list knows every type
   *  the OS runs, so it asks unless the resolved file is one the OS only shows. `'link'`: see pressedLinkAsks. */
  alwaysConfirm?: unknown
): Promise<FileLaunchConfirmation | undefined> {
  const canonical = await realpath(file);
  const info = await stat(canonical);
  const executable = info.isFile() && process.platform !== 'win32' && (info.mode & 0o111) !== 0;
  const ask =
    (alwaysConfirm === true && !osOnlyShows(canonical)) ||
    (alwaysConfirm === 'link' && pressedLinkAsks(file, canonical)) ||
    executable ||
    requiresFileLaunchConfirmation(canonical);
  if (ask && confirmedPath !== canonical) {
    return { confirmationPath: canonical };
  }
  const failure = await openPath(canonical);
  if (failure) throw new Error(`Unable to open file: ${failure}`);
}
