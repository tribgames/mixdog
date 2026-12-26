import { app } from 'electron';
import { readFile, unlink } from 'node:fs/promises';
import { join } from 'node:path';

import { writeJsonAtomicAsync } from '../../../../src/runtime/shared/atomic-file.mjs';
import type { DesktopUpdaterState } from '../shared/contract';
import { flushEditorBackups } from './editor-backup-flush';
import { relaunchWithoutSessionLink } from './session-link-scheme';
import type { AutoUpdatePreference, UpdaterReadyRecord } from './updater-controller';
import { createCoreUpdateGate, ctlWaitExit } from './updater-core';

const UPDATE_CHECK_INTERVAL_MS = 5 * 60 * 1000;

type UpdaterController = ReturnType<typeof import('./updater-controller').createUpdaterController>;
let controller: UpdaterController | undefined;
let checkInterval: NodeJS.Timeout | undefined;
let startPromise: Promise<void> | undefined;
let state: DesktopUpdaterState = { status: 'disabled' };
const listeners = new Set<(state: DesktopUpdaterState) => void>();

type UpdaterLog = (message: string, data?: Readonly<Record<string, unknown>>) => void;

function publish(next: DesktopUpdaterState): void {
  state = next;
  listeners.forEach((listener) => {
    listener(state);
  });
}

function readyPersistence(filePath: string) {
  return {
    async get(): Promise<UpdaterReadyRecord | undefined> {
      try {
        const value = JSON.parse(await readFile(filePath, 'utf8')) as Partial<UpdaterReadyRecord>;
        return typeof value.version === 'string' && value.version ? { version: value.version } : undefined;
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ENOENT' && !(error instanceof SyntaxError)) throw error;
        return undefined;
      }
    },
    async set(value: UpdaterReadyRecord): Promise<void> {
      await writeJsonAtomicAsync(filePath, value, { compact: true });
    },
    async clear(): Promise<void> {
      await unlink(filePath).catch((error: NodeJS.ErrnoException) => {
        if (error.code !== 'ENOENT') throw error;
      });
    },
  };
}

export const desktopUpdater = {
  getState: (): DesktopUpdaterState => state,
  subscribe(listener: (state: DesktopUpdaterState) => void): () => void {
    listeners.add(listener);
    listener(state);
    return () => listeners.delete(listener);
  },
  check(): Promise<DesktopUpdaterState> {
    return controller?.check() ?? Promise.resolve(state);
  },
  async install(confirmed = false): Promise<void> {
    if (!controller) throw new Error('Desktop updates are unavailable in this build.');
    await controller.install({ confirmed });
  },
  /** True (and the state says why) when an unconfirmed install would be held back. */
  async confirmBusy(): Promise<boolean> {
    return (await controller?.confirmBusy()) ?? false;
  },
};

export const PACKAGED_USER_DATA_DIRECTORY = 'mixdog-desktop';

/** `stop` disposes the app's own resources after the local core has exited. */
export function startAutoUpdater(
  stop: () => Promise<void>,
  readAutoUpdate: () => Promise<AutoUpdatePreference>,
  onCheck: () => void,
  report?: UpdaterLog
): void {
  if (controller || checkInterval || startPromise) return;
  if (!app.isPackaged || process.env.ELECTRON_RENDERER_URL) {
    // Dev/unpackaged builds silently disable updates; the state is already
    // published to the Settings UI. A console.info here leaks into whatever
    // terminal launched the app and reads like an in-app message.
    publish({ status: 'disabled' });
    return;
  }

  publish({ status: 'idle' });
  const automaticAllowed = async (): Promise<AutoUpdatePreference> => {
    try {
      return await readAutoUpdate();
    } catch (error) {
      report?.('automatic update preference unavailable', {
        error: error instanceof Error ? error.message : String(error),
      });
      return undefined;
    }
  };
  startPromise = (async () => {
    // Keep the updater modules off the critical Electron bootstrap graph while
    // starting packaged updates after deferred services become ready.
    const [
      electronUpdaterModule,
      { createUpdaterController, startUnattendedInstall },
      { isRehearsal, normalizeUpdaterDevFeed },
    ] = await Promise.all([import('electron-updater'), import('./updater-controller'), import('./updater-feed')]);
    const electronUpdater = electronUpdaterModule.default;
    const { autoUpdater } = electronUpdater;
    autoUpdater.channel = 'latest';
    autoUpdater.allowPrerelease = false;
    autoUpdater.allowDowngrade = false;
    autoUpdater.autoDownload = false;
    autoUpdater.autoInstallOnAppQuit = false;
    // The packaged dev loop serves artifacts on 127.0.0.1. Never let an
    // inherited environment redirect the shipping updater to a remote feed.
    const requestedDevFeed = String(process.env.MIXDOG_UPDATER_DEV_FEED || '').trim();
    const devFeed = normalizeUpdaterDevFeed(requestedDevFeed);
    if (requestedDevFeed && !devFeed) {
      console.warn('Mixdog ignored a non-loopback updater dev feed.');
    }
    // The updater's lines reach the launching terminal only in the loopback dev loop, whose smoke reads them
    // (scripts/linux-update-smoke.mjs); a shipped app keeps them in its diagnostics alone.
    autoUpdater.logger = devFeed ? console : null;
    if (devFeed) {
      autoUpdater.allowPrerelease = true;
      autoUpdater.allowDowngrade = true;
      autoUpdater.setFeedURL({ provider: 'generic', url: devFeed });
      console.info('Mixdog updater dev feed:', devFeed);
    }
    // Nobody is sitting in Settings to press Install during an automated loop.
    const devAutoInstall = Boolean(devFeed) && process.env.MIXDOG_UPDATER_DEV_AUTO_INSTALL === '1';
    controller = createUpdaterController({
      enabled: true,
      currentVersion: app.getVersion(),
      service: autoUpdater,
      persistence: readyPersistence(join(app.getPath('userData'), 'updater-ready.json')),
      stop,
      flushEditorBackups,
      restartApp() {
        relaunchWithoutSessionLink(app, process.argv);
        app.exit(0);
      },
      automaticAllowed,
      // The statistics' server counts every look as a PC that is on.
      onCheck: isRehearsal(devFeed, process.env, join(app.getPath('appData'), PACKAGED_USER_DATA_DIRECTORY))
        ? undefined
        : onCheck,
      // The packaged app's own core (extraResources `core/`) reports the old core's exit.
      core: createCoreUpdateGate({
        waitExit: ctlWaitExit(
          join(process.resourcesPath, 'core', process.platform === 'win32' ? 'mixdogd.exe' : 'mixdogd')
        ),
      }),
      log(message, data) {
        if (devFeed) console.info(`Mixdog ${message}`, data ?? '');
        report?.(message, data as Readonly<Record<string, unknown>> | undefined);
      },
    });
    controller.subscribe((next) => {
      if (devFeed) console.info('Mixdog updater status:', next);
      report?.('updater state', next);
      publish(next);
    });
    // Never confirmed: an inherited env var must not override the
    // running-work hold, so a busy loop run waits and retries.
    const stopUnattendedInstall = devAutoInstall
      ? startUnattendedInstall(controller, {
          allowed: automaticAllowed,
          log(message, data) {
            console.warn(`Mixdog ${message}`, data ?? '');
            report?.(message, data as Readonly<Record<string, unknown>> | undefined);
          },
        })
      : undefined;
    const startup = controller.start();
    checkInterval = setInterval(() => {
      void controller?.check(true);
    }, UPDATE_CHECK_INTERVAL_MS);
    checkInterval.unref();
    app.once('will-quit', () => {
      if (checkInterval) clearInterval(checkInterval);
      checkInterval = undefined;
      stopUnattendedInstall?.();
    });
    await startup;
  })().catch((error) => {
    // Missing or unreachable publish metadata must never delay application startup.
    console.warn('Mixdog auto-update initialization skipped:', error);
    report?.('updater initialization skipped', {
      error: error instanceof Error ? error.message : String(error),
    });
    publish({ status: 'error', message: error instanceof Error ? error.message : String(error) });
  });
}
