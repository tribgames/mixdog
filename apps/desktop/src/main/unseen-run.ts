import type { App, Dialog, MessageBoxOptions, Notification, Session, Shell } from 'electron';

interface SystemSurfaces {
  app: Pick<App, 'commandLine' | 'dock' | 'on'>;
  dialog: Dialog;
  shell: Pick<Shell, 'beep' | 'openExternal' | 'openPath' | 'showItemInFolder'>;
  Notification: { prototype: Pick<Notification, 'show'> };
}

/** The button Electron takes for a message box that is closed. */
function cancelButton({ buttons = [], cancelId, defaultId }: MessageBoxOptions): number {
  if (cancelId !== undefined) return cancelId;
  const named = buttons.findIndex((button) => /^(cancel|no)$/i.test(button));
  if (named >= 0) return named;
  return defaultId === 0 && buttons.length > 1 ? 1 : 0;
}

function cancelDialogs(dialog: Dialog, held: (what: string) => void): void {
  // Each takes its window, if any, before its options.
  const box = (args: unknown[]) => {
    const options = (args.at(-1) ?? {}) as MessageBoxOptions;
    held(`the message box "${options.message ?? ''}", answered as cancelled,`);
    return { response: cancelButton(options), checkboxChecked: options.checkboxChecked === true };
  };
  const picker = () => held('a file dialog, answered as cancelled,');
  Object.assign(dialog, {
    showMessageBox: async (...args: unknown[]) => box(args),
    showMessageBoxSync: (...args: unknown[]) => box(args).response,
    showErrorBox: (title: string) => held(`the error box "${title}"`),
    showCertificateTrustDialog: async () => held('a certificate dialog'),
    showOpenDialog: async () => {
      picker();
      return { canceled: true, filePaths: [] };
    },
    showOpenDialogSync: picker,
    showSaveDialog: async () => {
      picker();
      return { canceled: true, filePath: '' };
    },
    showSaveDialogSync: () => {
      picker();
      return '';
    },
  });
}

/** Refuses the pages of `session` their notifications, which Chromium hands to the system itself; every other permission is
 *  answered as before. */
function refuseNotifications(session: Session): void {
  const setRequest = session.setPermissionRequestHandler.bind(session);
  const setCheck = session.setPermissionCheckHandler.bind(session);
  session.setPermissionRequestHandler = (handler) =>
    setRequest((contents, permission, callback, details) => {
      if (permission === 'notifications') callback(false);
      else if (handler) handler(contents, permission, callback, details);
      else callback(true);
    });
  session.setPermissionCheckHandler = (handler) =>
    setCheck((contents, permission, origin, details) => {
      if (permission === 'notifications') return false;
      return handler ? handler(contents, permission, origin, details) : permission !== 'deprecated-sync-clipboard-read';
    });
  session.setPermissionRequestHandler(null);
  session.setPermissionCheckHandler(null);
}

/** Keeps off the user's screen and speakers what the system shows or plays for the app, wherever its windows are: dialogs,
 *  toasts, sounds, the Dock icon, and the browser, file or folder windows it would open. What is held is told to `log`. */
export function holdSystemSurfaces(
  { app, dialog, shell, Notification }: SystemSurfaces,
  log: (line: string) => void = console.log
): void {
  const held = (what: string) => log(`[hidden run] ${what} held (start with --show to have it)`);
  app.commandLine.appendSwitch('mute-audio');
  if (app.dock) {
    app.dock.bounce = () => -1;
    app.dock.hide();
  }
  app.on('session-created', refuseNotifications);
  cancelDialogs(dialog, held);
  shell.beep = () => {};
  shell.openExternal = async () => held('a page for the default browser');
  shell.openPath = async () => {
    held('a file or folder for its own app');
    return '';
  };
  shell.showItemInFolder = () => held('a file manager window');
  Notification.prototype.show = () => held('a system notification');
}
