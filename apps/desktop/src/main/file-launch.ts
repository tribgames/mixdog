import { realpath, stat } from 'node:fs/promises';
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

/** The response is a request for renderer confirmation, never permission to
 *  execute. Re-resolve on acceptance so a changed symlink needs a new answer. */
export async function launchFile(
  file: string,
  openPath: (path: string) => Promise<string>,
  confirmedPath?: unknown,
  /** The caller offers this launch for any file: no list knows every type
   *  the OS runs, so it asks unless the resolved file is one the OS only shows. */
  alwaysConfirm?: unknown
): Promise<FileLaunchConfirmation | undefined> {
  const canonical = await realpath(file);
  const info = await stat(canonical);
  const executable = info.isFile() && process.platform !== 'win32' && (info.mode & 0o111) !== 0;
  const ask =
    (alwaysConfirm === true && !osOnlyShows(canonical)) || executable || requiresFileLaunchConfirmation(canonical);
  if (ask && confirmedPath !== canonical) {
    return { confirmationPath: canonical };
  }
  const failure = await openPath(canonical);
  if (failure) throw new Error(`Unable to open file: ${failure}`);
}
