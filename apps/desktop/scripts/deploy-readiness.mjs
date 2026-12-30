// Whether a deploy's result serves, judged as a client would: the core the discovery file names says `serving`, answers an
// authenticated status of the expected version on its control listener, and opens a protocol session that answers a
// read-only call. A new pid alone proves none of this (a core publishes its file while blocked or migrating too).
//   node deploy-readiness.mjs --runtime-root=<dir> --version=<x.y.z> [--other-than-pid=<pid>] [--timeout-ms=<ms>]
// Prints { ready, reason, facts } and exits 0 only when ready.
//   node deploy-readiness.mjs --adopted-pid=<pid> --released-at=<iso> --diagnostics=<desktop-diagnostics.jsonl>
// Prints { adopted, reason } (waitAdoption) and exits 0 only when adopted.
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

/** The discovery file as a client reads it; null when there is none or it is not one. */
export async function readDiscovery(runtimeRoot, read = readFile) {
  let doc;
  try {
    doc = JSON.parse(await read(join(runtimeRoot, 'daemon.json'), 'utf8'));
  } catch (error) {
    if (error?.code === 'ENOENT' || error instanceof SyntaxError) return null;
    throw error;
  }
  const core = doc?.core;
  if (!Number.isInteger(doc?.pid) || !core) return null;
  return {
    pid: doc.pid,
    state: String(core.state ?? ''),
    rpcPort: Number.isInteger(core.rpc?.port) ? core.rpc.port : null,
    controlPort: Number.isInteger(core.control?.port) ? core.control.port : null,
    token: typeof doc.endpoints?.session?.token === 'string' ? doc.endpoints.session.token : null,
    instanceId: typeof core.instanceId === 'string' ? core.instanceId : '',
  };
}

/** `promise`, or a rejection once `ms` passed; `onLate` runs then (it ends what the promise was waiting on). */
function within(promise, ms, what, onLate = () => undefined) {
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => {
      timer = setTimeout(() => {
        onLate();
        reject(new Error(`${what} gave no answer within ${ms} ms`));
      }, ms);
    }),
  ]).finally(() => clearTimeout(timer));
}

/** One look, its requests sharing what is left before `deadline` (on the clock `now`): each request gets the time the
 *  ones before it left, and an answer that arrives after the deadline is not taken. `terminal` marks an answer waiting
 *  cannot change: a serving core of another version, or one refusing the token. */
export async function probeOnce({
  runtimeRoot,
  version,
  otherThanPid = 0,
  fetchImpl = fetch,
  openSession,
  read,
  now = Date.now,
  deadline = now() + 4_000,
}) {
  const left = () => Math.max(1, deadline - now());
  const doc = await readDiscovery(runtimeRoot, read);
  if (!doc) return { ready: false, reason: 'no core is published' };
  if (otherThanPid && doc.pid === otherThanPid)
    return { ready: false, reason: `the file still names the previous core ${doc.pid}` };
  if (doc.state !== 'serving' || !doc.rpcPort || !doc.controlPort || !doc.token) {
    return { ready: false, reason: `core ${doc.pid} is ${doc.state || 'unpublished'}` };
  }
  let status;
  try {
    const response = await fetchImpl(`http://127.0.0.1:${doc.controlPort}/mgmt/status`, {
      headers: { authorization: `Bearer ${doc.token}` },
      signal: AbortSignal.timeout(Math.min(4_000, left())),
    });
    if (response.status === 401 || response.status === 403) {
      return {
        ready: false,
        terminal: true,
        reason: `core ${doc.pid} refused the published token (HTTP ${response.status})`,
      };
    }
    if (!response.ok) return { ready: false, reason: `core ${doc.pid} status answered HTTP ${response.status}` };
    status = await response.json();
  } catch (error) {
    return { ready: false, reason: `core ${doc.pid} status unanswered: ${error?.message ?? error}` };
  }
  if (status?.state !== 'serving') return { ready: false, reason: `core ${doc.pid} reports ${status?.state}` };
  if (status.instanceId !== doc.instanceId) {
    return {
      ready: false,
      reason: `the control listener answers for instance ${status.instanceId}, not ${doc.instanceId}`,
    };
  }
  if (version && status.version !== version) {
    return { ready: false, terminal: true, reason: `core ${doc.pid} is version ${status.version}, not ${version}` };
  }
  if (now() >= deadline) return { ready: false, reason: `core ${doc.pid} answered its status only at the deadline` };
  const session = new AbortController();
  try {
    await within(openSession(doc, version, session.signal), left(), 'the protocol session', () => session.abort());
  } catch (error) {
    return { ready: false, reason: `core ${doc.pid} opened no session: ${error?.message ?? error}` };
  }
  // A timer can fire late on a busy loop, so the race above alone does not keep a late answer out.
  if (now() > deadline) return { ready: false, reason: `core ${doc.pid} opened its session only after the deadline` };
  return {
    ready: true,
    reason: 'serving',
    facts: { pid: doc.pid, instanceId: doc.instanceId, version: status.version, clients: status.clients },
  };
}

/** Looks until ready, a terminal answer, or `timeoutMs` (the desktop's own limit for a core to serve). No look outlasts the
 *  deadline: a core that accepts a request and never answers it is not ready when the time is up. */
export async function waitReady({
  timeoutMs = 120_000,
  intervalMs = 250,
  now = Date.now,
  sleep = (ms) => new Promise((done) => setTimeout(done, ms)),
  ...probe
}) {
  const deadline = now() + timeoutMs;
  for (;;) {
    const answer = await probeOnce({ ...probe, now, deadline });
    if (answer.ready || answer.terminal || now() >= deadline) return answer;
    await sleep(intervalMs);
  }
}

/** How long a core its app released waits for the next app before it ends (HANDOFF_WINDOW,
 *  native/core/crates/mixdog-daemon-lifecycle/src/lifecycle/model.rs). */
export const HANDOFF_WINDOW_MS = 120_000;

function processAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error?.code === 'EPERM';
  }
}

/** Whether an app started after `releasedAt` (ms; the app that released the core `pid` had ended by then) took that core
 *  over. Only that app tells: once the core accepts its `/mgmt/adopt`, it writes `desktop-core-adopted` with the pid to
 *  its diagnostics log (`diagnostics`, rotated to `.1`); a refused adoption is written nowhere. The pid alone tells
 *  nothing: a core no app adopts goes on serving until its handoff window, opened before `releasedAt`, runs out, and then
 *  ends. So the log is looked at every `intervalMs` until that report, the core's end, or the window's end. */
export async function waitAdoption({
  diagnostics,
  pid,
  releasedAt,
  intervalMs = 250,
  now = Date.now,
  sleep = (ms) => new Promise((done) => setTimeout(done, ms)),
  read = readFile,
  alive = processAlive,
}) {
  if (!Number.isInteger(pid) || pid <= 0 || !Number.isFinite(releasedAt)) {
    throw new Error(`no core pid (${pid}) or release instant (${releasedAt}) to look for an adoption of`);
  }
  const deadline = releasedAt + HANDOFF_WINDOW_MS;
  const reported = async () => {
    for (const path of [`${diagnostics}.1`, diagnostics]) {
      let text;
      try {
        text = await read(path, 'utf8');
      } catch (error) {
        if (error?.code === 'ENOENT') continue;
        throw error;
      }
      for (const line of text.split(/\r?\n/)) {
        let entry;
        try {
          entry = JSON.parse(line);
        } catch {
          continue;
        }
        const told = entry?.event === 'desktop-core-adopted' || entry?.event === 'desktop-core-not-adopted';
        if (told && entry.pid === pid && Date.parse(entry.at) >= releasedAt) return entry;
      }
    }
    return null;
  };
  for (;;) {
    const entry = await reported();
    if (entry?.event === 'desktop-core-adopted')
      return { adopted: true, reason: `the new app adopted core ${pid} at ${entry.at}` };
    if (entry) return { adopted: false, reason: `the new app was refused core ${pid} at ${entry.at}` };
    if (!alive(pid)) return { adopted: false, reason: `core ${pid} ended without the new app adopting it` };
    if (now() >= deadline) {
      return { adopted: false, reason: `the new app reported no adoption of core ${pid} within its handoff window` };
    }
    await sleep(Math.min(intervalMs, deadline - now()));
  }
}

/** A protocol session over the core's RPC listener, initialized with `version` (the core accepts only its own), and one
 *  read-only call through it. */
async function openProtocolSession(doc, version, signal) {
  await import('tsx');
  const { connect } = await import('../../../packages/protocol-client/src/index.ts');
  const { default: WebSocket } = await import('ws');
  const connector = {
    open(_target, sink) {
      const socket = new WebSocket(`ws://127.0.0.1:${doc.rpcPort}/rpc`, {
        headers: { Authorization: `Bearer ${doc.token}` },
        perMessageDeflate: false,
      });
      signal?.addEventListener('abort', () => socket.terminate(), { once: true });
      return new Promise((resolveWriter, reject) => {
        let opened = false;
        socket.on('open', () => {
          opened = true;
          resolveWriter({ send: (text) => socket.send(text), close: (code, reason) => socket.close(code, reason) });
        });
        socket.on('message', (data, isBinary) => {
          if (!isBinary) sink.frame(data.toString('utf8'));
        });
        socket.on('close', (code, reason) => {
          if (opened) sink.closed(code, reason.toString('utf8'));
        });
        socket.on('error', (error) => {
          if (!opened) reject(error);
        });
      });
    },
  };
  const client = await connect({
    target: { id: 'deploy-readiness' },
    connector,
    clientInfo: { name: 'deploy-readiness', title: 'deploy readiness', version, kind: 'cli' },
    capabilities: {},
    clock: { sleep: (ms) => new Promise((done) => setTimeout(done, ms)) },
    random: Math.random,
  });
  try {
    await client.call('project/list', {});
  } finally {
    await client.close().catch(() => undefined);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  const args = Object.fromEntries(
    process.argv
      .slice(2)
      .map((entry) => /^--([^=]+)=(.*)$/s.exec(entry))
      .filter(Boolean)
      .map((match) => [match[1], match[2]])
  );
  const answer = args['adopted-pid']
    ? await waitAdoption({
        diagnostics: args.diagnostics,
        pid: Number(args['adopted-pid']),
        releasedAt: Date.parse(args['released-at']),
      })
    : await waitReady({
        runtimeRoot: args['runtime-root'],
        version: args.version || '',
        otherThanPid: Number(args['other-than-pid']) || 0,
        timeoutMs: Number(args['timeout-ms']) || 120_000,
        openSession: openProtocolSession,
      });
  process.stdout.write(`${JSON.stringify(answer)}\n`);
  process.exit(answer.ready || answer.adopted ? 0 : 1);
}
