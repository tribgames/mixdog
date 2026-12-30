// Headless browsers shared by the test processes of one runner run. The runner owns them: a test process leases one
// for each launch it asks for, holds it alone until it closes it, and works in an isolated browser context of its own,
// so nothing reaches the next lease but a browser already started. Any lease that touches browser-wide state (outside
// its own contexts) or leaves any context or target behind causes that browser to be closed instead of reused; one
// leased by a process that ended without closing it is closed. Each Chrome is launched with `--remote-debugging-pipe`
// owned by the runner (alongside `--remote-debugging-port=0` for client WebSocket connections), so it exits whenever
// the runner ends — normal exit, test failure, Ctrl+C, or hard kill.
import diagnosticsChannel from 'node:diagnostics_channel';
import { readFile } from 'node:fs/promises';
import { connect, createServer } from 'node:net';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

export const BROWSER_POOL_ENV = 'MIXDOG_TEST_BROWSER_POOL';
const DEFAULT_LAUNCH_TIMEOUT_MS = 30_000;
const REPORT_STDERR_LINES = 40;
// A page that left a command unanswered: how long each question put to it may take, and how many of the exceptions it
// threw first are told.
const ASK_TIMEOUT_MS = 5000;
const KEPT_EXCEPTIONS = 5;

// The launch options a pooled browser is started with; a launch asking for another option starts its own browser.
const PROCESS_OPTIONS = ['channel', 'executablePath', 'headless', 'args', 'ignoreDefaultArgs'];
// Options of the client's connection, passed to connect.
const CONNECTION_OPTIONS = ['defaultViewport', 'slowMo', 'protocolTimeout', 'acceptInsecureCerts'];
// Options handled per lease rather than baked into the pooled browser key.
const LEASE_OPTIONS = ['timeout', 'handleSIGINT', 'handleSIGTERM', 'handleSIGHUP'];
const SHAREABLE = new Set([...PROCESS_OPTIONS, ...CONNECTION_OPTIONS, ...LEASE_OPTIONS]);

const STANDARD_ERRORS = { Error, TypeError, RangeError, URIError, SyntaxError, ReferenceError };
const PUPPETEER_ERRORS = [
  'TimeoutError',
  'ProtocolError',
  'TargetCloseError',
  'ConnectionClosedError',
  'UnsupportedOperation',
  'TouchError',
  'PuppeteerError',
];

// Browser-root CDP commands that either read state or manage the connection/context lifecycle safely.
const SAFE_BROWSER_METHODS = new Set([
  'Browser.getVersion',
  'Browser.getWindowForTarget',
  'Browser.getWindowBounds',
  'Emulation.getScreenInfos',
  'Extensions.getExtensions',
  'IO.read',
  'IO.close',
  'Target.createBrowserContext',
  'Target.detachFromTarget',
  'Target.getBrowserContexts',
  'Target.getTargetInfo',
  'Target.getTargets',
  'Target.setAutoAttach',
  'Target.setDiscoverTargets',
]);
// CDP commands safe only when explicitly scoped to one of this lease's browserContextIds.
const CONTEXT_SCOPED_METHODS = new Set([
  'Browser.grantPermissions',
  'Browser.resetPermissions',
  'Browser.setDownloadBehavior',
  'Browser.setPermission',
  'Storage.clearCookies',
  'Storage.getCookies',
  'Storage.setCookies',
  'Target.createTarget',
  'Target.disposeBrowserContext',
]);
// CDP commands safe on the browser root only when targeting a target in one of this lease's contexts.
const TARGET_SCOPED_METHODS = new Set(['Target.activateTarget', 'Target.attachToTarget', 'Target.closeTarget']);
// Commands that mutate browser-wide state even when sent on a page session.
const PAGE_TAINTING_PREFIXES = ['Extensions.', 'PWA.', 'Tracing.'];
const PAGE_TAINTING_METHODS = new Set([
  'Emulation.addScreen',
  'Emulation.removeScreen',
  'Emulation.setPrimaryScreen',
  'Page.setDownloadBehavior',
  'Security.setIgnoreCertificateErrors',
  'Target.openDevTools',
]);

function canonical(value) {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === 'object')
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((name) => [name, canonical(value[name])])
    );
  return value;
}

const pick = (options, names) =>
  Object.fromEntries(names.filter((name) => options[name] !== undefined).map((name) => [name, options[name]]));

/** The options a pooled browser for `options` is started with, or null when the launch cannot share one. */
export function pooledProcessOptions(options = {}) {
  if (Object.keys(options).some((name) => !SHAREABLE.has(name))) return null;
  if (options.headless === false) return null;
  if (options.ignoreDefaultArgs === true) return null;
  if (Array.isArray(options.ignoreDefaultArgs) && options.ignoreDefaultArgs.some((arg) => /^--headless\b/.test(arg))) {
    return null;
  }
  const args = options.args ?? [];
  if (
    !Array.isArray(args) ||
    args.some((arg) => typeof arg !== 'string' || /^--(user-data-dir|remote-debugging)/.test(arg))
  )
    return null;
  return canonical({ ...pick(options, PROCESS_OPTIONS), headless: options.headless ?? true });
}

function serializeError(error) {
  return {
    name: typeof error?.name === 'string' ? error.name : 'Error',
    message: typeof error?.message === 'string' ? error.message : String(error),
    stack: typeof error?.stack === 'string' ? error.stack : undefined,
    code: error?.code,
    originalMessage: error?.originalMessage,
  };
}

async function deserializeError(serialized, moduleUrl) {
  let mod = null;
  if (PUPPETEER_ERRORS.includes(serialized.name)) {
    mod = await import(moduleUrl).catch(() => null);
  }
  const Ctor = mod?.[serialized.name] ?? STANDARD_ERRORS[serialized.name] ?? Error;
  const error = new Ctor(serialized.message);
  if (serialized.name && error.name !== serialized.name) error.name = serialized.name;
  if (serialized.code !== undefined) error.code = serialized.code;
  if (serialized.originalMessage !== undefined) error.originalMessage = serialized.originalMessage;
  if (serialized.stack) error.stack = serialized.stack;
  return error;
}

async function makeTimeoutError(moduleUrl, message) {
  const mod = await import(moduleUrl).catch(() => null);
  if (mod?.TimeoutError) return new mod.TimeoutError(message);
  const error = new Error(message);
  error.name = 'TimeoutError';
  return error;
}

function lines(socket, onLine) {
  let pending = '';
  socket.setEncoding('utf8');
  socket.on('data', (chunk) => {
    pending += chunk;
    for (let end = pending.indexOf('\n'); end >= 0; end = pending.indexOf('\n')) {
      const line = pending.slice(0, end);
      pending = pending.slice(end + 1);
      onLine(JSON.parse(line));
    }
  });
}

const send = (socket, message) => {
  if (!socket.destroyed && socket.writable) socket.write(`${JSON.stringify(message)}\n`);
};

async function readWsEndpoint(userDataDir, browser, deadline, isClosing, puppeteerModule, watch) {
  const portFile = join(userDataDir, 'DevToolsActivePort');
  watch.endpoint = { since: Date.now(), reads: 0, last: 'not read yet' };
  while (browser.connected && !isClosing()) {
    watch.endpoint.reads += 1;
    try {
      const text = await readFile(portFile, 'utf8');
      const [port, path] = text.trim().split(/\r?\n/);
      if (port && path) {
        watch.endpoint.last = 'read';
        return `ws://127.0.0.1:${port}${path}`;
      }
      watch.endpoint.last = 'present but incomplete';
    } catch (error) {
      /* Chrome may still be writing DevToolsActivePort */
      watch.endpoint.last = `unreadable (${error.code ?? error.message})`;
    }
    if (deadline !== null && Date.now() >= deadline) {
      const Ctor = puppeteerModule.TimeoutError ?? Error;
      const error = new Ctor('Timed out waiting for DevToolsActivePort');
      error.name = 'TimeoutError';
      throw error;
    }
    await delay(10);
  }
  throw new Error(
    isClosing() ? 'the test browser pool is closing' : 'Browser closed before DevTools endpoint was ready'
  );
}

// The browser processes being launched, by profile directory: puppeteer.launch keeps its child process to itself until
// it returns, so the child is found as Node creates it.
const launchWatches = new Map();
let watchingSpawns = false;
function onSpawn({ process: child }) {
  // Published before the spawn fills in its file, arguments and pipes; the spawn's own error is emitted after this tick.
  process.nextTick(() => {
    const watch = [...launchWatches.entries()].find(([dir]) =>
      child.spawnargs?.some((arg) => arg === `--user-data-dir=${dir}`)
    )?.[1];
    if (!watch || watch.child) return;
    watch.child = child;
    child.once('error', (error) => {
      watch.spawnError = error;
    });
    child.once('exit', (code, signal) => {
      watch.exit = { code, signal };
    });
    watch.closed = new Promise((resolve) => child.once('close', resolve));
    let partial = '';
    child.stderr?.on('data', (chunk) => {
      const lines = (partial + chunk).split(/\r?\n/);
      partial = lines.pop();
      watch.stderr.push(...lines.filter((line) => line.trim()));
      watch.stderr.splice(0, Math.max(0, watch.stderr.length - REPORT_STDERR_LINES));
    });
    child.stderr?.once('end', () => {
      if (partial.trim()) watch.stderr.push(partial);
      watch.stderr.splice(0, Math.max(0, watch.stderr.length - REPORT_STDERR_LINES));
    });
  });
}

function watchLaunch(userDataDir) {
  if (!watchingSpawns) {
    diagnosticsChannel.subscribe('child_process', onSpawn);
    watchingSpawns = true;
  }
  const watch = { startedAt: Date.now(), stage: 'puppeteer.launch', child: null, stderr: [], endpoint: null };
  launchWatches.set(userDataDir, watch);
  return watch;
}

/** Why a launch failed or was slow: what ran, whether its process lived, its last stderr lines and the endpoint wait. */
export function describeLaunch(watch, { outcome, options, error }) {
  const { child, exit, spawnError, endpoint } = watch;
  const executable = child?.spawnfile ?? options.executablePath ?? `(channel ${options.channel ?? 'default'})`;
  const args = child?.spawnargs?.slice(1) ?? options.args ?? [];
  const state = spawnError
    ? `never started (${spawnError.code ?? spawnError.message})`
    : !child
      ? 'not spawned'
      : exit
        ? `pid ${child.pid}, exited with ${exit.signal ? `signal ${exit.signal}` : `code ${exit.code}`}`
        : `pid ${child.pid}, still running`;
  const wait = endpoint
    ? `waited ${Date.now() - endpoint.since} ms over ${endpoint.reads} reads, last: ${endpoint.last}`
    : 'not waited on (puppeteer.launch had not returned)';
  return [
    `[test-browser-pool] browser launch ${outcome} after ${Date.now() - watch.startedAt} ms, at ${watch.stage}${
      error ? `: ${String(error.message ?? error).split('\n')[0]}` : ''
    }`,
    `  executable: ${executable}`,
    `  args: ${args.join(' ')}`,
    `  process: ${state}`,
    `  DevToolsActivePort: ${wait}`,
    `  stderr (last ${watch.stderr.length} lines):`,
    ...watch.stderr.map((line) => `    ${line}`),
    '',
  ].join('\n');
}

/** Starts the pool's server; browsers start on the first lease that needs one, under `profileRoot`. */
export async function startBrowserPool({ profileRoot, report = (text) => process.stderr.write(text) }) {
  const idle = new Map();
  const running = new Set();
  const starting = new Set();
  const sockets = new Set();
  const poolAbort = new AbortController();
  let started = 0;
  let closing = false;
  let closingPromise = null;

  const shut = async (entry) => {
    try {
      await entry.browser.close();
    } catch {
      entry.browser.process?.()?.kill?.('SIGKILL');
    } finally {
      for (const stream of entry.browser.process?.()?.stdio ?? []) {
        stream?.destroy?.();
      }
    }
  };

  async function launch(moduleUrl, options, key, timeout, signal) {
    const puppeteerModule = await import(moduleUrl);
    const puppeteer = puppeteerModule.default;
    const timeoutMs = timeout === undefined ? DEFAULT_LAUNCH_TIMEOUT_MS : timeout;
    const deadline = typeof timeoutMs === 'number' && timeoutMs > 0 ? Date.now() + timeoutMs : null;
    started += 1;
    const userDataDir = join(profileRoot, String(started));
    const watch = watchLaunch(userDataDir);
    const launchOptions = {
      ...options,
      args: [...(options.args ?? []), '--remote-debugging-pipe', '--remote-debugging-port=0'],
      pipe: true,
      userDataDir,
      handleSIGINT: false,
      handleSIGTERM: false,
      handleSIGHUP: false,
      signal,
      ...(timeout !== undefined ? { timeout } : {}),
    };
    try {
      // Both flags are passed explicitly: `--remote-debugging-pipe` makes Puppeteer open fds 3/4 so Chrome exits
      // whenever the runner dies (even on hard kill), while `--remote-debugging-port=0` exposes a loopback WebSocket
      // endpoint (written to DevToolsActivePort) for test processes to connect to.
      const browser = await puppeteer.launch(launchOptions);
      // Puppeteer's PipeTransport detaches its own 'error' listeners on dispose and @puppeteer/browsers leaves
      // stdin/stdout/stderr without one; on Linux, closing or killing Chrome can emit ECONNRESET from Pipe.onStreamRead.
      for (const stream of browser.process?.()?.stdio ?? []) {
        stream?.on?.('error', () => {});
      }
      const entry = { browser, session: null, key, endpoint: '', targets: new Set() };
      running.add(entry);
      browser.once('disconnected', () => {
        running.delete(entry);
        const list = idle.get(key) ?? [];
        if (list.includes(entry)) list.splice(list.indexOf(entry), 1);
      });
      try {
        watch.stage = 'DevToolsActivePort';
        entry.endpoint = await readWsEndpoint(userDataDir, browser, deadline, () => closing, puppeteerModule, watch);
        watch.stage = 'CDP session';
        entry.session = await browser.target().createCDPSession();
        const { targetInfos } = await entry.session.send('Target.getTargets');
        entry.targets = new Set(targetInfos.map((t) => t.targetId));
      } catch (error) {
        await shut(entry);
        throw error;
      }
      if (closing) {
        await shut(entry);
        throw new Error('the test browser pool is closing');
      }
      if (deadline !== null && Date.now() > deadline)
        report(describeLaunch(watch, { outcome: `missed its ${timeoutMs} ms deadline`, options: launchOptions }));
      return entry;
    } catch (error) {
      if (!closing) {
        // Lines a process wrote just before it exited can still be in its pipe; a child it left alive may hold the pipe
        // open, so the wait for its close is bounded.
        if (watch.exit) await Promise.race([watch.closed, delay(1000)]);
        report(describeLaunch(watch, { outcome: 'failed', options: launchOptions, error }));
      }
      throw error;
    } finally {
      launchWatches.delete(userDataDir);
    }
  }

  async function take(moduleUrl, options, timeout, signal) {
    if (closing) throw new Error('the test browser pool is closing');
    const key = JSON.stringify([moduleUrl, options]);
    const entry = idle.get(key)?.pop();
    if (entry) return entry;
    const launching = launch(moduleUrl, options, key, timeout, signal);
    starting.add(launching);
    return launching.finally(() => starting.delete(launching));
  }

  async function clean(entry) {
    if (!entry.browser.connected) return false;
    const [{ browserContextIds }, { targetInfos }] = await Promise.all([
      entry.session.send('Target.getBrowserContexts'),
      entry.session.send('Target.getTargets'),
    ]);
    return browserContextIds.length === 0 && targetInfos.every((t) => entry.targets.has(t.targetId));
  }

  async function giveBack(entry, reusable) {
    if (reusable && !closing && (await clean(entry).catch(() => false))) {
      idle.set(entry.key, [...(idle.get(entry.key) ?? []), entry]);
      return;
    }
    await shut(entry);
  }

  const server = createServer((socket) => {
    sockets.add(socket);
    const leaseAbort = new AbortController();
    let lease = null;
    let leasing = null;
    let released = false;
    socket.on('error', () => {});
    socket.on('close', () => {
      sockets.delete(socket);
      if (!lease) leaseAbort.abort();
      if (!released) void leasing?.then((entry) => entry && shut(entry));
    });
    lines(socket, (message) => {
      if (message.lease) {
        const signal = AbortSignal.any([poolAbort.signal, leaseAbort.signal]);
        leasing = take(message.module, message.options, message.timeout, signal).then(
          (entry) => {
            if (socket.destroyed || closing) {
              void shut(entry);
              return null;
            }
            lease = entry;
            send(socket, { endpoint: entry.endpoint, pid: entry.browser.process()?.pid });
            return entry;
          },
          (error) => {
            send(socket, { error: serializeError(error) });
            return null;
          }
        );
      } else if (message.release && lease && !released) {
        released = true;
        void giveBack(lease, message.reusable === true).finally(() => send(socket, { released: true }));
      }
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  server.unref();
  const { port } = server.address();
  return {
    env: { [BROWSER_POOL_ENV]: `127.0.0.1:${port}` },
    close() {
      if (!closingPromise) {
        closingPromise = (async () => {
          closing = true;
          poolAbort.abort();
          server.close();
          for (const socket of sockets) socket.destroy();
          // A browser still starting shuts itself once started.
          await Promise.allSettled([...starting]);
          await Promise.all([...running].map(shut));
        })();
      }
      return closingPromise;
    },
  };
}

/** Makes `puppeteer.launch` lease a browser from the runner's pool (BROWSER_POOL_ENV) when the options allow; without
 *  the pool, and for other options, it launches as before. `moduleUrl` is where the pool imports the same puppeteer. */
export function leaseLaunches(puppeteer, moduleUrl, env = process.env) {
  const address = env[BROWSER_POOL_ENV];
  if (!address) return;
  const [host, port] = address.split(':');
  const launch = puppeteer.launch.bind(puppeteer);
  puppeteer.launch = (options = {}) => {
    const processOptions = pooledProcessOptions(options);
    return processOptions
      ? lease(puppeteer, { host, port: Number(port), moduleUrl, processOptions, options })
      : launch(options);
  };
}

function withDeadline(promise, deadline, moduleUrl, ms) {
  if (deadline === null) return promise;
  const remaining = Math.max(0, deadline - Date.now());
  let timer = null;
  const timeoutPromise = new Promise((_, reject) => {
    timer = setTimeout(() => {
      void makeTimeoutError(moduleUrl, `Timed out after waiting ${ms}ms`).then(reject);
    }, remaining);
    timer.unref?.();
  });
  return Promise.race([promise, timeoutPromise]).finally(() => clearTimeout(timer));
}

/** A socket that fails rejects with its event, which a report prints as {}. */
function connectError(error, endpoint, pid) {
  if (error instanceof Error) return error;
  let alive = true;
  try {
    process.kill(pid, 0);
  } catch {
    alive = false;
  }
  const why = error?.error?.code ?? (error?.message || error?.type || String(error));
  return new Error(
    `${why}: no connection to the leased browser at ${endpoint} (pid ${pid}, ${alive ? 'running' : 'gone'})`,
    {
      cause: error?.error,
    }
  );
}

async function lease(puppeteer, { host, port, moduleUrl, processOptions, options }) {
  const timeoutMs = options.timeout === undefined ? DEFAULT_LAUNCH_TIMEOUT_MS : options.timeout;
  const deadline = typeof timeoutMs === 'number' && timeoutMs > 0 ? Date.now() + timeoutMs : null;
  const socket = connect(port, host);
  // Prevent an unhandled 'error' event (e.g. ECONNRESET) if the pool closes while a lease is held.
  socket.on('error', () => {});
  const replies = [];
  const waiting = [];
  lines(socket, (message) => (waiting.length ? waiting.shift()(message) : replies.push(message)));
  const reply = () =>
    new Promise((resolve, reject) => {
      if (replies.length) return resolve(replies.shift());
      if (socket.destroyed || !socket.readable) return reject(new Error('the test browser pool closed the lease'));
      const onClose = () => reject(new Error('the test browser pool closed the lease'));
      const onError = (error) => reject(error);
      waiting.push((message) => {
        socket.off('close', onClose);
        socket.off('error', onError);
        resolve(message);
      });
      socket.once('close', onClose);
      socket.once('error', onError);
    });
  let browser = null;
  try {
    send(socket, {
      lease: true,
      module: moduleUrl,
      options: processOptions,
      ...(options.timeout !== undefined ? { timeout: options.timeout } : {}),
    });
    const { endpoint, pid, error } = await withDeadline(reply(), deadline, moduleUrl, timeoutMs);
    if (error) throw await deserializeError(error, moduleUrl);
    browser = await withDeadline(
      puppeteer.connect({ browserWSEndpoint: endpoint, ...pick(options, CONNECTION_OPTIONS) }).catch((error) => {
        throw connectError(error, endpoint, pid);
      }),
      deadline,
      moduleUrl,
      timeoutMs
    );
    const context = await withDeadline(browser.createBrowserContext(), deadline, moduleUrl, timeoutMs);
    // A launched browser's process, as far as a test uses it: killing it ends this lease's browser alone.
    const chrome = { pid, kill: (signal = 'SIGKILL') => process.kill(pid, signal) };
    return patchLeasedBrowser(browser, context, {
      chrome,
      acceptInsecureCerts: Boolean(options.acceptInsecureCerts),
      release: async (reusable) => {
        send(socket, { release: true, reusable });
        await reply();
        socket.end();
      },
    });
  } catch (error) {
    await browser?.disconnect().catch(() => {});
    socket.destroy();
    throw error;
  }
}

const shorten = (text, head, tail = 0) =>
  text.length <= head + tail ? text : `${text.slice(0, head)} … ${tail ? text.slice(-tail) : ''}`;

const DRAWS_FRAMES = `new Promise((resolve) => {
  requestAnimationFrame(() => resolve('draws frames'));
  setTimeout(() => resolve('draws no frame'), 1000);
}).then((frames) => document.visibilityState + ', ' + frames)`;
// A harness that waits says for what in `window.waitingFor()`.
const WAITING_FOR = `typeof waitingFor === 'function' ? String(waitingFor()) : ''`;

/** What a page was doing that left a command unanswered until the protocol timeout. `ask` sends it another command. */
async function describeUnanswered({ params = {}, exceptions, ask }) {
  const { functionDeclaration, expression, arguments: args, executionContextId, contextId } = params;
  // Puppeteer names the caller's place at the end of the source it sends.
  const [source, place] = (functionDeclaration ?? expression ?? JSON.stringify(params)).split(
    /\s*\/\/# sourceURL=pptr:[^;\s]*;/
  );
  const report = [`unanswered: ${shorten(source, 200)}`];
  if (place) report.push(`asked at: ${decodeURIComponent(place.trim())}`);
  if (args?.length) report.push(`arguments: ${shorten(JSON.stringify(args), 100, 400)}`);
  report.push(...exceptions.map((text) => `page exception: ${text}`));
  const evaluate = async (source, context) => {
    const { result } = await ask('Runtime.evaluate', {
      expression: source,
      contextId: context,
      awaitPromise: true,
      returnByValue: true,
    });
    return result.value;
  };
  try {
    const { frameTree } = await ask('Page.getFrameTree');
    // A world of its own: a harness may have replaced the page's timers and frames.
    const own = await ask('Page.createIsolatedWorld', { frameId: frameTree.frame.id });
    const waited = await evaluate(WAITING_FOR, executionContextId ?? contextId);
    report.push(`page: ${await evaluate(DRAWS_FRAMES, own.executionContextId)}`);
    if (waited) report.push(`waiting for: ${waited}`);
    const waits = await evaluate(WAITING_FOR, executionContextId ?? contextId);
    if (waits !== waited) report.push(`after a frame was asked for: ${waits}`);
  } catch (error) {
    if (!isProtocolTimeout(error)) report.push(`page: could not be asked (${error.message})`);
    else {
      // Stopping a script is the one of these a page takes while the script runs.
      const stopped = await ask('Runtime.terminateExecution')
        .then(() => ask('Page.getFrameTree'))
        .then(
          () => true,
          () => false
        );
      report.push(
        `page: stuck in ${stopped ? 'a script that never ended' : "the browser's own work, no script to stop"}`
      );
    }
  }
  return report.map((line) => `\n  ${line}`).join('');
}

const isProtocolTimeout = (error) => /timed out\. Increase the 'protocolTimeout'/.test(error?.message);

// Patches this lease's own `CdpBrowser` instance in place (so `page.browser()`, `target.browser()`, and
// `context.browser()` all see the same isolated view): default-context APIs route to `context`, and every CDP command
// sent over `browser._connection` is checked so any browser-wide mutation marks the Chrome non-reusable. A command a
// page leaves unanswered until the protocol timeout fails with what the page was doing.
function patchLeasedBrowser(browser, context, { chrome, acceptInsecureCerts, release }) {
  const contexts = new Map([[context.id, context]]);
  let tainted = acceptInsecureCerts;
  let closed = null;

  const origTargets = browser.targets.bind(browser);
  const origWaitForTarget = browser.waitForTarget.bind(browser);
  const origCreateBrowserContext = browser.createBrowserContext.bind(browser);
  const origDisposeContext = browser._disposeContext.bind(browser);
  const origDisconnect = browser.disconnect.bind(browser);
  const origWsEndpoint = browser.wsEndpoint.bind(browser);

  const connection = browser._connection;
  const inLeaseContext = (sessionId) => {
    let session = connection?.session?.(sessionId);
    while (session) {
      try {
        const target = session.target();
        if (contexts.has(target.browserContext().id)) return true;
        if (target.type() === 'browser') return false;
      } catch {
        /* session not bound to a target yet; walk to parent */
      }
      const parent = session.parentSession?.();
      if (!parent || parent === session) break;
      session = parent;
    }
    return false;
  };
  const targetInLease = (targetId) =>
    Boolean(targetId) && origTargets().some((t) => t._targetId === targetId && contexts.has(t.browserContext().id));

  const thrown = new Map();
  const exceptionsOf = (sessionId) => {
    const kept = thrown.get(sessionId) ?? [];
    if (!thrown.has(sessionId)) {
      thrown.set(sessionId, kept);
      connection.session(sessionId)?.on('Runtime.exceptionThrown', ({ exceptionDetails: { exception, text } }) => {
        if (kept.length < KEPT_EXCEPTIONS) kept.push(exception?.description ?? text);
      });
    }
    return kept;
  };

  if (connection && typeof connection._rawSend === 'function') {
    const rawSend = connection._rawSend.bind(connection);
    connection._rawSend = (callbacks, method, params, sessionId, sendOptions) => {
      if (!tainted) {
        if (sessionId) {
          if (method === 'Runtime.runIfWaitingForDebugger') {
            // TargetManager resumes newly attached targets before binding `session.target()`.
          } else if (!inLeaseContext(sessionId)) {
            tainted = true;
          } else if (method.startsWith('Browser.')) {
            const safe =
              SAFE_BROWSER_METHODS.has(method) ||
              (CONTEXT_SCOPED_METHODS.has(method) && contexts.has(params?.browserContextId));
            if (!safe) tainted = true;
          } else if (
            PAGE_TAINTING_METHODS.has(method) ||
            (PAGE_TAINTING_PREFIXES.some((prefix) => method.startsWith(prefix)) &&
              !SAFE_BROWSER_METHODS.has(method) &&
              method !== 'PWA.getOsAppState') ||
            (method === 'Target.createTarget' && !contexts.has(params?.browserContextId))
          ) {
            tainted = true;
          }
        } else {
          const safe =
            SAFE_BROWSER_METHODS.has(method) ||
            (CONTEXT_SCOPED_METHODS.has(method) && contexts.has(params?.browserContextId)) ||
            (TARGET_SCOPED_METHODS.has(method) && targetInLease(params?.targetId));
          if (!safe) tainted = true;
        }
      }
      const answer = rawSend(callbacks, method, params, sessionId, sendOptions);
      if (!sessionId) return answer;
      const exceptions = exceptionsOf(sessionId);
      return answer.catch(async (error) => {
        if (isProtocolTimeout(error)) {
          error.message += await describeUnanswered({
            params,
            exceptions,
            ask: (command, asked) => rawSend(callbacks, command, asked, sessionId, { timeout: ASK_TIMEOUT_MS }),
          });
        }
        throw error;
      });
    };
  } else {
    tainted = true;
  }

  const close = () =>
    (closed ??= (async () => {
      for (const each of [...contexts.values()]) await each.close().catch(() => {});
      await origDisconnect().catch(() => {});
      await release(!tainted).catch(() => {});
    })());

  const belongsToLease = (target) => target.type() === 'browser' || contexts.has(target.browserContext().id);

  browser.process = () => chrome;
  browser.wsEndpoint = () => {
    tainted = true;
    return origWsEndpoint();
  };
  browser.defaultBrowserContext = () => context;
  browser.browserContexts = () => [...contexts.values()];
  browser.newPage = (pageOptions) => context.newPage(pageOptions);
  browser.targets = () => origTargets().filter(belongsToLease);
  browser.waitForTarget = (predicate, waitOptions) =>
    origWaitForTarget((target) => belongsToLease(target) && predicate(target), waitOptions);
  browser.createBrowserContext = async (contextOptions) => {
    const created = await origCreateBrowserContext(contextOptions);
    contexts.set(created.id, created);
    return created;
  };
  browser._disposeContext = async (contextId) => {
    await origDisposeContext(contextId);
    contexts.delete(contextId);
  };
  browser.close = close;
  browser.disconnect = close;
  return browser;
}
