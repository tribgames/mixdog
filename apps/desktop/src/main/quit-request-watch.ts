import { readFile, rm } from 'node:fs/promises';

/** Written after the pid by a deploy that replaces only this app: the quit hands the core off instead of stopping it. */
const QUIT_REQUEST_RELEASES_CORE = 'release-core';

const QUIT_REQUEST_POLL_MS = 150;

export interface QuitRequestWatchOptions {
  path: string;
  pid: number;
  /** Called once, after the request file is removed. */
  onQuit: (releasesCore: boolean) => void;
  pollMs?: number;
  /** Test seams for a disk that does not answer. */
  readText?: (path: string) => Promise<string>;
  remove?: (path: string) => Promise<void>;
}

const readUtf8 = (path: string): Promise<string> => readFile(path, 'utf8');
const removeForced = (path: string): Promise<void> => rm(path, { force: true });

/** Polls the quit-request file off the event loop: a disk frozen by a volume snapshot stalls only the pending check,
 *  and no tick starts while one is still waiting. Returns `stop`. */
export function watchQuitRequest({
  path,
  pid,
  onQuit,
  pollMs = QUIT_REQUEST_POLL_MS,
  readText = readUtf8,
  remove = removeForced,
}: QuitRequestWatchOptions): () => void {
  // The request last read and not yet taken: one is taken only once two reads in a row agree, so a writer that does not
  // rename it into place is never read mid-write (empty, or the pid without `release-core`) as an ordinary quit.
  let unsettledRequest: string | null = null;
  let checking = false;
  let stopped = false;
  let timer: ReturnType<typeof setInterval> | null = null;
  const pause = (): void => {
    if (timer) clearInterval(timer);
    timer = null;
  };
  const stop = (): void => {
    stopped = true;
    pause();
  };
  const check = async (): Promise<void> => {
    let raw: string;
    try {
      raw = await readText(path);
    } catch (error) {
      if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') unsettledRequest = null;
      return;
    }
    if (!timer) return;
    if (raw !== unsettledRequest) {
      unsettledRequest = raw;
      return;
    }
    const [requestPid = '', mode] = raw.trim().split(/\s+/);
    if (/^\d+$/.test(requestPid) && Number(requestPid) !== pid) return;
    pause();
    try {
      await remove(path);
    } catch {}
    if (stopped) return;
    onQuit(mode === QUIT_REQUEST_RELEASES_CORE);
  };
  timer = setInterval(() => {
    if (checking) return;
    checking = true;
    void check().finally(() => {
      checking = false;
    });
  }, pollMs);
  timer.unref();
  return stop;
}
