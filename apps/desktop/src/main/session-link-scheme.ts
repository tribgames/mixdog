import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, readFile, realpath, rename, rm, stat, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { delimiter, dirname, isAbsolute, join } from 'node:path';
import { SESSION_LINK_SCHEME, sessionDeepLink, sessionIdFromArgv, sessionIdFromLink } from '../shared/session-link';

const linkedSessionId = (handed: string | readonly string[]): string | null =>
  typeof handed === 'string' ? sessionIdFromLink(handed) : sessionIdFromArgv(handed);

/** Opens the session a link handed to this app names: the URL macOS passes (`open-url`), or
 *  the arguments of a launch on Windows and Linux. Anything that is not a valid session link
 *  is ignored; false then. */
export function openLinkedSession(
  activation: { activate(sessionId: string, source: 'link'): void },
  handed: string | readonly string[]
): boolean {
  const sessionId = linkedSessionId(handed);
  if (!sessionId) return false;
  activation.activate(sessionId, 'link');
  return true;
}

/** A launch or link reaching the running app by any route (`second-instance`, `open-url`). During a quit it
 *  goes to the quit's relaunch (quit-sequence.ts `secondInstance`), which reopens on the latest session asked
 *  for: the quitting window must not take it. Otherwise its session opens here; `unopened` when it names none. */
export function receiveSessionLink(
  quit: { secondInstance(sessionId: string | null): boolean },
  activation: { activate(sessionId: string, source: 'link'): void },
  handed: string | readonly string[]
): 'relaunch' | 'opened' | 'unopened' {
  if (quit.secondInstance(linkedSessionId(handed))) return 'relaunch';
  return openLinkedSession(activation, handed) ? 'opened' : 'unopened';
}

/** The arguments of a launch that may be read as its options: those before `--`. What follows
 *  `--` arrived with a link the OS handed over, whatever that text looks like. */
export function optionsOfLaunch(argv: readonly string[]): readonly string[] {
  const marker = argv.indexOf('--');
  return marker < 0 ? argv : argv.slice(0, marker);
}

/** Restarts the app with this launch's arguments, less any session link they carry: this
 *  instance delivered that link, so the next one must not open it again. A link the Windows
 *  handler passed goes with its `--` and everything after it: that text came with the link and
 *  would become switches without the `--`. `opening` is a session a later launch asked for that
 *  this instance did not open (it was quitting): it follows a `--`, so the next instance opens
 *  it and never reads it as an option. Without either link the restart keeps Electron's own
 *  arguments. */
export function relaunchWithoutSessionLink(
  app: { relaunch(options?: { args?: string[] }): void },
  argv: readonly string[],
  opening: string | null = null
): void {
  const args = argv.slice(1);
  const marker = args.indexOf('--');
  const handed = marker >= 0 && sessionIdFromLink(args[marker + 1]) ? args.slice(0, marker) : args;
  const kept = handed.filter((arg) => !sessionIdFromLink(arg));
  if (opening) app.relaunch({ args: [...kept, '--', sessionDeepLink(opening)] });
  else if (kept.length === args.length) app.relaunch();
  else app.relaunch({ args: kept });
}

/** Arguments the Windows handler puts before the link: `--` ends Chromium's switches, so no
 *  text in a link can be read as one. */
const WINDOWS_SESSION_LINK_ARGS = ['--'];

/** Makes this app the per-user handler of `mixdog://` links on Windows. The builder's
 *  `protocols` entry reaches the macOS bundle (CFBundleURLTypes) and the deb's desktop entry
 *  (x-scheme-handler), but no Windows installer step: there the installed app
 *  writes HKCU\Software\Classes\mixdog at each launch, which also restores it after another
 *  program took the scheme. A development run (unpackaged) or an isolated profile
 *  (MIXDOG_DESKTOP_USER_DATA) never touches it: the installed app's registration must keep
 *  opening the installed app. */
export function registerSessionLinkScheme(
  app: {
    isPackaged: boolean;
    setAsDefaultProtocolClient(protocol: string, path?: string, args?: string[]): boolean;
  },
  launch: { platform: NodeJS.Platform; env: NodeJS.ProcessEnv; execPath: string }
): boolean {
  if (launch.platform !== 'win32' || !app.isPackaged || launch.env.MIXDOG_DESKTOP_USER_DATA) return false;
  return app.setAsDefaultProtocolClient(SESSION_LINK_SCHEME, launch.execPath, WINDOWS_SESSION_LINK_ARGS);
}

/** The desktop entry the deb installs (electron-builder names it after the executable). */
const DEB_DESKTOP_ENTRY = 'mixdog-desktop.desktop';
/** The per-user entry an AppImage run writes: a link handler only, kept apart from the deb's. */
export const APPIMAGE_DESKTOP_ENTRY = 'mixdog-desktop-appimage.desktop';
const SCHEME_MIME_TYPE = `x-scheme-handler/${SESSION_LINK_SCHEME}`;

export type AppImageLinkRegistration =
  | { outcome: 'registered'; entry: string }
  | { outcome: 'skipped'; reason: 'not-appimage' }
  | { outcome: 'skipped'; reason: 'deb-installed'; removed: boolean }
  | { outcome: 'unavailable'; reason: 'xdg-mime-missing' | 'unsupported-path'; message?: string }
  /** `removed`: the entry an earlier start wrote for this AppImage was taken back. */
  | { outcome: 'unavailable'; reason: 'unsafe-location'; message: string; removed: boolean }
  | { outcome: 'failed'; message: string };

/** What the registration reads of the system; a test stands in for each. */
export interface AppImageRegistrationHost {
  run(file: string, args: readonly string[]): Promise<void>;
  uid: number;
  realpath(path: string): Promise<string>;
  stat(path: string): Promise<{ uid: number; mode: number; isFile(): boolean; isDirectory(): boolean }>;
}

const runFile = (file: string, args: readonly string[]): Promise<void> =>
  new Promise((resolve, reject) => {
    execFile(file, [...args], (error) => (error ? reject(error) : resolve()));
  });

const errorText = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** A desktop entry string value: a backslash is written doubled. */
const entryString = (value: string): string => value.replace(/\\/g, '\\\\');

/** Characters the desktop entry spec reserves in an Exec argument, and braces, which a shell
 *  expands; control characters are refused before this. */
const EXEC_RESERVED = /[\s"'\\<>~|&;$*?#(){}`]/u;

/** One Exec argument. A path without reserved characters is written bare: xdg-open's generic
 *  fallback splits Exec on whitespace and does not remove quotes. Otherwise it is quoted with
 *  `"`, `` ` ``, `$` and `\` escaped inside, then escaped as a string. A literal `%` is doubled
 *  either way so it is not a field code. */
const execArgument = (value: string): string =>
  (EXEC_RESERVED.test(value) ? entryString(`"${value.replace(/["`$\\]/g, '\\$&')}"`) : value).replace(/%/g, '%%');

function userDataHome(env: NodeJS.ProcessEnv): string {
  return env.XDG_DATA_HOME && isAbsolute(env.XDG_DATA_HOME)
    ? env.XDG_DATA_HOME
    : join(env.HOME || homedir(), '.local', 'share');
}

function userConfigHome(env: NodeJS.ProcessEnv): string {
  return env.XDG_CONFIG_HOME && isAbsolute(env.XDG_CONFIG_HOME)
    ? env.XDG_CONFIG_HOME
    : join(env.HOME || homedir(), '.config');
}

function systemDataDirs(env: NodeJS.ProcessEnv): string[] {
  return (env.XDG_DATA_DIRS || '/usr/local/share:/usr/share').split(delimiter).filter((dir) => isAbsolute(dir));
}

const unsupportedPath = (path: string): boolean => !isAbsolute(path) || /\p{Cc}/u.test(path);

/** Takes this app's AppImage entry out of a mimeapps.list's `mixdog` handler lists; other
 *  handlers named there stay. True when the file changed. */
async function dropAppImageHandler(list: string): Promise<boolean> {
  let text: string;
  try {
    text = await readFile(list, 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return false;
    throw error;
  }
  let section = '';
  let changed = false;
  const lines = text.split('\n').flatMap((line) => {
    const header = /^\s*\[(.*)\]\s*$/.exec(line);
    if (header) {
      section = header[1];
      return [line];
    }
    const separator = line.indexOf('=');
    if (
      (section !== 'Default Applications' && section !== 'Added Associations') ||
      separator < 0 ||
      line.slice(0, separator).trim() !== SCHEME_MIME_TYPE
    ) {
      return [line];
    }
    const handlers = line
      .slice(separator + 1)
      .split(';')
      .map((handler) => handler.trim())
      .filter(Boolean);
    const kept = handlers.filter((handler) => handler !== APPIMAGE_DESKTOP_ENTRY);
    if (kept.length === handlers.length) return [line];
    changed = true;
    return kept.length > 0 ? [`${SCHEME_MIME_TYPE}=${kept.join(';')};`] : [];
  });
  if (changed) await replaceFile(list, lines.join('\n'));
  return changed;
}

/** Writes a file's new text beside it and renames it into place, so a failed write leaves the
 *  old text whole. A symlinked file (a dotfile link) is replaced at its target, keeping the link. */
async function replaceFile(file: string, text: string): Promise<void> {
  const target = await realpath(file);
  const next = `${target}.mixdog-new`;
  try {
    // Never through something already at that name: a link planted there would redirect the write.
    await writeFile(next, text, { flag: 'wx' });
    await rename(next, target);
  } catch (error) {
    await rm(next, { force: true }).catch(() => undefined);
    throw error;
  }
}

/** Removes what an AppImage run registered: its per-user entry and, in the user's mimeapps.list
 *  (and the older one under the data folder that xdg-mime once wrote), the handler naming it.
 *  True when anything was removed. */
async function removeAppImageRegistration(env: NodeJS.ProcessEnv): Promise<boolean> {
  const entry = join(userDataHome(env), 'applications', APPIMAGE_DESKTOP_ENTRY);
  let removed = existsSync(entry);
  await rm(entry, { force: true });
  for (const list of [
    join(userConfigHome(env), 'mimeapps.list'),
    join(userDataHome(env), 'applications', 'mimeapps.list'),
  ]) {
    if (await dropAppImageHandler(list)) removed = true;
  }
  return removed;
}

const writableByOthers = (mode: number): boolean => (mode & 0o022) !== 0;

/** The AppImage's real path when no other user can put another file there. With all symlinks
 *  resolved, the file is a regular file, and its folder and every folder above, up to `/`, a
 *  directory, each owned by this user or root and not writable by group or others. A sticky
 *  shared folder such as /tmp is refused anywhere on the path: its sticky bit does not stop
 *  another user from creating the path once what was below it is gone. A symlinked folder is
 *  judged at its target, and the entry names the real path. A refused file's real path comes
 *  with the problem when it could be read. */
async function privateAppImage(
  appImage: string,
  host: Pick<AppImageRegistrationHost, 'uid' | 'realpath' | 'stat'>
): Promise<{ path: string } | { problem: string; path?: string }> {
  const trusted = (owner: number): boolean => owner === host.uid || owner === 0;
  let path: string | undefined;
  try {
    path = await host.realpath(appImage);
    const folder = dirname(path);
    const [file, directory] = await Promise.all([host.stat(path), host.stat(folder)]);
    if (!file.isFile() || !trusted(file.uid) || writableByOthers(file.mode)) {
      return { problem: `${path} is not a file of this user or root closed to writes by others`, path };
    }
    if (!directory.isDirectory() || !trusted(directory.uid) || writableByOthers(directory.mode)) {
      return { problem: `${folder} is not a folder of this user or root closed to writes by others`, path };
    }
    for (let above = dirname(folder), below = folder; above !== below; below = above, above = dirname(above)) {
      const ancestor = await host.stat(above);
      if (!ancestor.isDirectory() || !trusted(ancestor.uid) || writableByOthers(ancestor.mode)) {
        return { problem: `${above} lets another user replace the folders below it`, path };
      }
    }
    return { path };
  } catch (error) {
    return { problem: errorText(error), path };
  }
}

/** True when this app's AppImage entry, as a start wrote it, runs one of `paths`. */
async function entryRuns(entry: string, paths: readonly string[]): Promise<boolean> {
  let text: string;
  try {
    text = await readFile(entry, 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return false;
    throw error;
  }
  const tryExec = text
    .split('\n')
    .find((line) => line.startsWith('TryExec='))
    ?.slice('TryExec='.length);
  return tryExec !== undefined && paths.some((path) => entryString(path) === tryExec);
}

/** Makes the running AppImage the per-user handler of `mixdog://` links: no package installs an
 *  entry for it. Each start rewrites the entry with the AppImage now running, so a moved or
 *  updated file is followed; TryExec makes the entry ignored once that file is gone, and an
 *  AppImage in a place another user can write is not registered, so a stale entry never starts
 *  another user's file: the entry an earlier start wrote for that same AppImage, before its
 *  place became writable by others, is taken back. Once the deb is installed it is the handler:
 *  any start of an installed identity that sees it removes this registration. A development run
 *  or an isolated profile touches nothing, as on Windows. Without xdg-mime nothing is written.
 *  Never throws. */
export async function registerAppImageSessionLinkScheme(
  app: { isPackaged: boolean },
  launch: { platform: NodeJS.Platform; env: NodeJS.ProcessEnv },
  host: Partial<AppImageRegistrationHost> = {}
): Promise<AppImageLinkRegistration> {
  const { env } = launch;
  if (launch.platform !== 'linux' || !app.isPackaged || env.MIXDOG_DESKTOP_USER_DATA) {
    return { outcome: 'skipped', reason: 'not-appimage' };
  }
  if (systemDataDirs(env).some((dir) => existsSync(join(dir, 'applications', DEB_DESKTOP_ENTRY)))) {
    try {
      return { outcome: 'skipped', reason: 'deb-installed', removed: await removeAppImageRegistration(env) };
    } catch (error) {
      return { outcome: 'failed', message: errorText(error) };
    }
  }
  const appImage = env.APPIMAGE;
  if (!appImage) return { outcome: 'skipped', reason: 'not-appimage' };
  if (unsupportedPath(appImage)) return { outcome: 'unavailable', reason: 'unsupported-path' };
  const located = await privateAppImage(appImage, {
    uid: host.uid ?? process.getuid?.() ?? -1,
    realpath: host.realpath ?? realpath,
    stat: host.stat ?? stat,
  });
  const applications = join(userDataHome(env), 'applications');
  const entry = join(applications, APPIMAGE_DESKTOP_ENTRY);
  if ('problem' in located) {
    try {
      const ours = await entryRuns(entry, located.path ? [located.path, appImage] : [appImage]);
      const removed = ours && (await removeAppImageRegistration(env));
      return { outcome: 'unavailable', reason: 'unsafe-location', message: located.problem, removed };
    } catch (error) {
      return { outcome: 'failed', message: errorText(error) };
    }
  }
  if (unsupportedPath(located.path)) return { outcome: 'unavailable', reason: 'unsupported-path' };
  const run = host.run ?? runFile;
  try {
    await run('xdg-mime', ['--version']);
  } catch (error) {
    return { outcome: 'unavailable', reason: 'xdg-mime-missing', message: errorText(error) };
  }
  try {
    await mkdir(applications, { recursive: true });
    await writeFile(
      entry,
      [
        '[Desktop Entry]',
        'Type=Application',
        'Name=Mixdog',
        // `--` ends the switches: text arriving with the link is never read as one.
        `Exec=${execArgument(located.path)} -- %u`,
        `TryExec=${entryString(located.path)}`,
        'Terminal=false',
        'NoDisplay=true',
        `MimeType=${SCHEME_MIME_TYPE};`,
        '',
      ].join('\n')
    );
    await run('xdg-mime', ['default', APPIMAGE_DESKTOP_ENTRY, SCHEME_MIME_TYPE]);
  } catch (error) {
    return { outcome: 'failed', message: errorText(error) };
  }
  return { outcome: 'registered', entry };
}
