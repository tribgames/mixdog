import { watch } from 'node:fs';
import { readFile, rm, stat } from 'node:fs/promises';
import { basename, dirname } from 'node:path';

/** Written after the pid by a deploy that replaces only this app: the quit hands the core off instead of stopping it. */
const QUIT_REQUEST_RELEASES_CORE = 'release-core';

const QUIT_REQUEST_POLL_MS = 150;
// Well inside the time a deploy waits for the quit (dev-update-windows.ps1, 10 s).
const QUIT_REQUEST_RECHECK_MS = 5_000;

export interface QuitRequestWatchOptions {
  path: string;
  pid: number;
  /** Called once, after the request file is removed. */
  onQuit: (releasesCore: boolean) => void;
  /** Test seams for a disk that does not answer. */
  readText?: (path: string) => Promise<string>;
  remove?: (path: string) => Promise<void>;
  /** Calls `onName` for each change in `directory` and `onEnd` once the watch is lost; throws where it cannot watch. */
  watchDirectory?: (directory: string, onName: (name: string | null) => void, onEnd: () => void) => { close(): void };
  /** Differs once `directory` was removed and made again, or replaced. */
  folderIdentity?: (directory: string) => Promise<string>;
}

const readUtf8 = (path: string): Promise<string> => readFile(path, 'utf8');
const removeForced = (path: string): Promise<void> => rm(path, { force: true });

async function identify(directory: string): Promise<string> {
  const { dev, ino, birthtimeNs } = await stat(directory, { bigint: true });
  return `${dev}:${ino}:${birthtimeNs}`;
}

function watchNames(directory: string, onName: (name: string | null) => void, onEnd: () => void): { close(): void } {
  const watcher = watch(directory, { persistent: false }, (_event, name) => onName(name));
  watcher.on('error', onEnd);
  watcher.on('close', onEnd);
  return watcher;
}

/** Reads the quit-request file at the start, as its folder reports it, and at a slow beat besides: a watch on a folder
 *  that was removed or replaced stays and tells nothing, so the beat also sets it anew. Where the folder cannot be
 *  watched, the file is read all the time. Reads run off the event loop: a disk frozen by a volume snapshot stalls only
 *  the pending check, and no tick starts while one is still waiting. Returns `stop`. */
export function watchQuitRequest({
  path,
  pid,
  onQuit,
  readText = readUtf8,
  remove = removeForced,
  watchDirectory = watchNames,
  folderIdentity = identify,
}: QuitRequestWatchOptions): () => void {
  // The request last read and not yet taken: one is taken only once two reads in a row agree, so a writer that does not
  // rename it into place is never read mid-write (empty, or the pid without `release-core`) as an ordinary quit.
  let unsettledRequest: string | null = null;
  let checking = false;
  let stopped = false;
  let taken = false;
  let reports = 0;
  let watcher: { close(): void } | null = null;
  let watchedFolder: string | null = null;
  let looking = false;
  let timer: ReturnType<typeof setInterval> | null = null;
  let beat: ReturnType<typeof setInterval> | null = null;
  const pause = (): void => {
    if (timer) clearInterval(timer);
    timer = null;
  };
  const unwatch = (): void => {
    const held = watcher;
    watcher = null;
    held?.close();
  };
  const end = (): void => {
    pause();
    if (beat) clearInterval(beat);
    beat = null;
    unwatch();
  };
  const stop = (): void => {
    stopped = true;
    end();
  };
  /** Rest until the next report, unless one arrived while this read ran. */
  const rest = (seen: number): void => {
    if (watcher && seen === reports) pause();
  };
  const check = async (): Promise<void> => {
    const seen = reports;
    let raw: string;
    try {
      raw = await readText(path);
    } catch (error) {
      if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') {
        unsettledRequest = null;
        rest(seen);
      }
      return;
    }
    if (!timer) return;
    if (raw !== unsettledRequest) {
      unsettledRequest = raw;
      return;
    }
    const [requestPid = '', mode] = raw.trim().split(/\s+/);
    if (/^\d+$/.test(requestPid) && Number(requestPid) !== pid) return rest(seen);
    taken = true;
    end();
    try {
      await remove(path);
    } catch {}
    if (stopped) return;
    onQuit(mode === QUIT_REQUEST_RELEASES_CORE);
  };
  const poll = (): void => {
    if (stopped || taken || timer) return;
    timer = setInterval(() => {
      if (checking) return;
      checking = true;
      void check().finally(() => {
        checking = false;
      });
    }, QUIT_REQUEST_POLL_MS);
    timer.unref();
  };
  const directory = dirname(path);
  const file = basename(path);
  const onName = (name: string | null): void => {
    if (name !== null && name !== file) return;
    reports += 1;
    poll();
  };
  const setWatch = (): void => {
    unwatch();
    try {
      const made: { close(): void } = watchDirectory(directory, onName, () => {
        // A watch already replaced reports its close late.
        if (watcher !== made) return;
        unwatch();
        poll();
      });
      watcher = made;
    } catch {
      // No watch to be had (no watch handle left, say): the file is read all the time.
    }
  };
  const look = async (): Promise<void> => {
    const folder = await folderIdentity(directory).catch(() => null);
    if (stopped || taken) return;
    if (folder === null) unwatch();
    else if (!watcher || folder !== watchedFolder) setWatch();
    watchedFolder = folder;
    poll();
  };
  setWatch();
  beat = setInterval(() => {
    if (looking) return;
    looking = true;
    void look().finally(() => {
      looking = false;
    });
  }, QUIT_REQUEST_RECHECK_MS);
  beat.unref();
  poll();
  return stop;
}
