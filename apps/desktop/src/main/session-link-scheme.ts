import { SESSION_LINK_SCHEME, sessionIdFromArgv, sessionIdFromLink } from '../shared/session-link';

/** Opens the session a link handed to this app names: the URL macOS passes (`open-url`), or
 *  the arguments of a launch on Windows and Linux. Anything that is not a valid session link
 *  is ignored; false then. */
export function openLinkedSession(
  activation: { activate(sessionId: string, source: 'link'): void },
  handed: string | readonly string[]
): boolean {
  const sessionId = typeof handed === 'string' ? sessionIdFromLink(handed) : sessionIdFromArgv(handed);
  if (!sessionId) return false;
  activation.activate(sessionId, 'link');
  return true;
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
 *  would become switches without the `--`. Without a link the restart keeps Electron's own
 *  arguments. */
export function relaunchWithoutSessionLink(
  app: { relaunch(options?: { args?: string[] }): void },
  argv: readonly string[]
): void {
  const args = argv.slice(1);
  const marker = args.indexOf('--');
  const handed = marker >= 0 && sessionIdFromLink(args[marker + 1]) ? args.slice(0, marker) : args;
  const kept = handed.filter((arg) => !sessionIdFromLink(arg));
  if (kept.length === args.length) app.relaunch();
  else app.relaunch({ args: kept });
}

/** Arguments the Windows handler puts before the link: `--` ends Chromium's switches, so no
 *  text in a link can be read as one. */
const WINDOWS_SESSION_LINK_ARGS = ['--'];

/** Makes this app the per-user handler of `mixdog://` links where nothing else registers it.
 *  The builder's `protocols` entry reaches the macOS bundle (CFBundleURLTypes) and the Linux
 *  desktop entry (x-scheme-handler), but no Windows installer step: there the installed app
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
