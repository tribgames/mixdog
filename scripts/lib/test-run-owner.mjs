// Tells a run that whoever started it is gone: the process that started it ended, or nobody reads its output any more.
// A run whose output goes to a file was put in the background on purpose and has no such owner.
import { fstatSync, write } from 'node:fs';
import { win32 } from 'node:path';

// For a run started by another tool of ours that keeps its output in a file: it does end with that tool.
export const OWNED_ENV = 'MIXDOG_TEST_OWNED';
const LOOK_EVERY_MS = 1000;
const isWindows = process.platform === 'win32';
// What npm puts between a shell and the script it runs.
const WRAPPER = /^(?:cmd|node)\.exe$/i;

const isAlive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === 'EPERM';
  }
};

function keepsOutputInFile() {
  const output = fstatSync(1);
  return output.isFile() || (output.isCharacterDevice() && !process.stdout.isTTY);
}

/** The processes between `pid` and the program that started npm, that program included. For Windows, whose pids keep
 *  naming an ended parent. */
export function starters(snapshot, pid) {
  const byPid = new Map(snapshot.map((entry) => [entry.pid, entry]));
  const chain = [];
  let child = byPid.get(pid);
  while (child) {
    const parent = byPid.get(child.ppid);
    // A pid whose holder is younger than its child was taken over after the parent ended.
    if (!parent || parent.created > child.created) break;
    chain.push(parent.pid);
    if (!WRAPPER.test(win32.basename(parent.exe))) break;
    child = parent;
  }
  return chain;
}

/** Calls `onGone` once when the owner of this run is gone; returns the function that stops looking. `snapshot` lists
 *  the live processes ({ pid, ppid, created, exe }). */
export function watchOwner(onGone, { snapshot, env = process.env } = {}) {
  const inFile = keepsOutputInFile();
  let timer = null;
  const stop = () => {
    clearInterval(timer);
    timer = null;
  };
  const gone = () => {
    if (!timer) return;
    stop();
    onGone();
  };
  for (const stream of [process.stdout, process.stderr]) {
    stream.on('error', (error) => {
      if (error.code !== 'EPIPE') throw error;
      if (!inFile) gone();
    });
  }
  if (inFile && !env[OWNED_ENV]) return stop;

  const parent = process.ppid;
  // A starter that ended before the first look is as gone as one that ends later. POSIX hands its children to another
  // process at once, which cannot be told from a starter there.
  let watched = [parent];
  if (isWindows && env.npm_lifecycle_event) {
    void snapshot().then((entries) => {
      watched = [...new Set([...watched, ...starters(entries, process.pid)])];
    });
  }
  timer = setInterval(() => {
    if (isWindows ? !watched.every(isAlive) : process.ppid !== parent) return gone();
    // An empty write reaches no reader, and fails once there is none. POSIX reports that only for a real write.
    if (isWindows && !inFile && !process.stdout.isTTY) {
      write(1, new Uint8Array(0), (error) => {
        if (error?.code === 'EPIPE') gone();
      });
    }
  }, LOOK_EVERY_MS);
  timer.unref();
  return stop;
}
