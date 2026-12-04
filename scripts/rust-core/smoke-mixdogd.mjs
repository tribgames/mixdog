#!/usr/bin/env node
// Starts the real `mixdogd serve` on an isolated profile, connects the protocol client (packages/protocol-client, the
// client the TUI and desktop use), opens a thread and answers a status call.
//   Boot: the core composes, binds its sessions and announces ready, each once and in that order (its daemon.log
//   marks), answers thread/start and toolsStatus, and exits with code 0 on its own stop (judgeBoot). The times from the
//   spawn (serving, answered, exit) and the slowest boot steps are printed, not judged: a runner's speed is not the core's.
//   Tool failures: the check provokes one failure it controls (a scripted model turn calls `read` with arguments that
//   must fail) and requires exactly that row in the core's history/tool-failures.jsonl and no other. A missing or empty
//   spool fails.
//   Crash recovery: a real shell appends once, then the core is killed before the tool answers. Reopening the same
//   profile must report an unknown outcome in both model messages and the client snapshot, without repeating the append.
// `--loop <ms>` repeats the boot for that long.
// Usage: node scripts/rust-core/smoke-mixdogd.mjs --mixdogd <path> [--loop <ms>]
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, watch, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { stageExecutable, startCore, within } from './lib/core-session.mjs';
import { startScriptedProvider } from './lib/scripted-provider.mjs';

// A start or a call that has not answered by now is hung, not slow: it fails with a message instead of waiting.
const HANG_MS = 60_000;
const OWNER = 'rs-tool-failures';
const THREAD = {
  kind: 'task',
  session: {
    toolProfile: 'headless',
    toolMode: 'full',
    approvalMode: 'implicit',
    disallowDelegation: true,
    autoWakeCompletions: false,
    webSearch: false,
    memory: false,
  },
};
const startThread = async (core, route, interactive = false) => {
  const started = await within(
    core.call('thread/start', {
      ...THREAD,
      ...(interactive ? { session: { ...THREAD.session, toolProfile: 'interactive' } } : {}),
      projectPath: core.paths.workspace,
      draft: {
        projectPath: core.paths.workspace,
        route,
        ...(interactive ? {} : { workflowId: 'headless' }),
        orchestrationMode: 'none',
      },
    }),
    HANG_MS,
    'thread/start'
  );
  const threadId = started?.thread?.id;
  if (!threadId) throw new Error(`thread/start answered without a thread: ${JSON.stringify(started).slice(0, 200)}`);
  return threadId;
};

// The one copy of each `bin` that every core of this process runs, removed when the process exits. A copy per core is a first
// launch per core, and on Apple silicon Rosetta translates each new copy of an x86_64 binary whole.
const stagedCopies = new Map();
function stagedCopy(bin) {
  if (!stagedCopies.size) {
    process.once('exit', () => {
      for (const exe of stagedCopies.values()) {
        try {
          rmSync(dirname(exe), { recursive: true, force: true });
        } catch (error) {
          console.error(`could not remove ${dirname(exe)}: ${error.message}`);
        }
      }
    });
  }
  if (!stagedCopies.has(bin))
    stagedCopies.set(bin, stageExecutable(mkdtempSync(join(tmpdir(), 'mixdog-smoke-bin-')), bin));
  return stagedCopies.get(bin);
}

async function withCore(bin, config, work) {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-boot-smoke-'));
  let core;
  let value;
  let exit;
  let runError = null;
  let stopError = null;
  try {
    core = await startCore({ staged: stagedCopy(bin), root, config, readyTimeoutMs: HANG_MS });
    value = await work(core);
  } catch (error) {
    runError = error;
  }
  try {
    exit = await core?.stop();
  } catch (error) {
    stopError = error;
  }
  const exitMs = core ? performance.now() - core.spawnedAt : undefined;
  const spool = core ? join(core.paths.dataDir, 'history', 'tool-failures.jsonl') : null;
  const rows = spool && existsSync(spool) ? readFileSync(spool, 'utf8').split(/\r?\n/).filter(Boolean) : null;
  const daemonLog = core ? join(core.paths.dataDir, 'daemon.log') : null;
  const phases =
    daemonLog && existsSync(daemonLog)
      ? [...readFileSync(daemonLog, 'utf8').matchAll(/boot-phase phase=(\S+) status=mark totalMs=([\d.]+)/g)].map(
          ([, phase, ms]) => ({ phase, ms: Number(ms) })
        )
      : [];
  try {
    rmSync(root, { recursive: true, force: true });
  } catch (error) {
    // A killed core's executable can stay locked on Windows for a moment; the directory is scratch and must not
    // replace the run's own failure.
    console.error(`could not remove ${root}: ${error.message}`);
  }
  if (runError) {
    if (stopError) console.error(stopError.message);
    throw runError;
  }
  if (stopError) throw stopError;
  return { value, exit, exitMs, rows, phases };
}

/** The steps every boot logs, in the order the daemon takes them (`compose.rs`, `lib.rs` serve). */
const BOOT_ORDER = ['compose-start', 'core-composed', 'sessions-bound', 'daemon-ready'];

/**
 * The verdict on one boot, from what the daemon logged and how it ended: each step of BOOT_ORDER marked exactly once (a
 * second mark is a second boot) and in that order by its instant, and an exit with code 0 and no signal after the
 * core's own stop. Returns the problems, none for a good boot; no time is judged.
 * @param {{ phase: string, ms: number }[]} phases
 * @param {{ code: number|null, signal: string|null }|undefined} exit
 */
export function judgeBoot(phases, exit) {
  const problems = [];
  const marks = BOOT_ORDER.map((phase) => phases.filter((mark) => mark.phase === phase));
  BOOT_ORDER.forEach((phase, i) => {
    if (marks[i].length !== 1) problems.push(`the daemon marked ${phase} ${marks[i].length} times, not once`);
  });
  if (!problems.length) {
    const at = marks.map(([mark]) => mark.ms);
    for (let i = 1; i < at.length; i += 1)
      if (at[i] < at[i - 1])
        problems.push(`${BOOT_ORDER[i]} (${at[i]}ms) was marked before ${BOOT_ORDER[i - 1]} (${at[i - 1]}ms)`);
  }
  if (exit?.code !== 0 || exit?.signal != null)
    problems.push(`the core did not exit cleanly on its stop: ${JSON.stringify(exit ?? null)}`);
  return problems;
}

/** The boot's slowest steps from the daemon's own marks (ms from `serve` entry, so launch and the login-shell read come before them).
 *  A mark stamped with an earlier instant can be written after later ones, so the steps follow the instants, not the file order. */
export function slowestBootSteps(phases, count = 6) {
  const marks = [{ phase: 'serve-entry', ms: 0 }, ...[...phases].sort((a, b) => a.ms - b.ms)];
  return marks
    .slice(1)
    .map((mark, i) => ({ step: `${marks[i].phase} -> ${mark.phase}`, ms: mark.ms - marks[i].ms }))
    .sort((a, b) => b.ms - a.ms)
    .slice(0, count);
}

/** One boot: the parts of the interval from the spawn, in ms, the daemon's marks and the exit. No tool runs, so no tool
 *  failure may appear. */
export async function bootOnce(bin) {
  const { value, exit, exitMs, rows, phases } = await withCore(bin, {}, async (core) => {
    const servingMs = performance.now() - core.spawnedAt;
    const threadId = await startThread(core, { provider: 'anthropic-oauth', model: 'smoke' });
    const status = await within(core.call('tools/toolsStatus', { threadId }), HANG_MS, 'tools/toolsStatus');
    if (!status || typeof status !== 'object') throw new Error('tools/toolsStatus answered nothing');
    return { firstLaunchMs: core.firstLaunchMs, servingMs, answeredMs: performance.now() - core.spawnedAt };
  });
  if (rows?.length) throw new Error(`tool failures appeared during the boot smoke:\n${rows.join('\n').slice(0, 600)}`);
  return { ...value, exit, exitMs, phases };
}

const CUSTOM = 'custom-11111111-1111-4111-8111-111111111111';
const scriptedConfig = (provider) => ({
  agent: {
    providers: {
      [CUSTOM]: {
        type: 'custom',
        name: 'smoke',
        protocol: 'openai-chat',
        baseURL: provider.baseURL,
        auth: 'none',
        models: [{ id: 'smoke' }],
      },
    },
  },
});

/**
 * The tool-failure check: a scripted model turn calls `read` with no path, which the core must fail, and the spool must
 * hold exactly that row, matching the expected row (judgeToolFailureRows). Throws when the spool is missing, empty or holds another row.
 */
export async function toolFailureCheck(bin) {
  const provider = await startScriptedProvider({ tool: 'read', args: '{}' });
  let result;
  try {
    const startedAt = Date.now();
    result = await withCore(bin, scriptedConfig(provider), async (core) => {
      const threadId = await startThread(core, { provider: CUSTOM, model: 'smoke' });
      await within(
        core.call('turn/start', { threadId, input: { prompt: 'call the tool', options: {} } }),
        HANG_MS,
        'turn/start'
      );
      // The second model request carries the failed tool's result back: the failure has happened.
      const request = await within(provider.toolResult, HANG_MS, 'the scripted turn reaching its tool result');
      const answer = JSON.parse(request.body).messages.find((m) => m.role === 'tool')?.content ?? '';
      if (!/requires "path"/.test(answer))
        throw new Error(
          `the provoked tool call did not fail as scripted; the tool answered: ${String(answer).slice(0, 200)}`
        );
      return { sessionId: threadId, cwd: core.paths.workspace, startedAt };
    });
  } finally {
    await provider.close();
  }
  return judgeToolFailureRows(result.rows, { ...result.value, endedAt: Date.now() });
}

/**
 * Production run host, tool, store and protocol client across an actual process kill. Only the provider is scripted.
 * The fixture fsyncs its non-idempotent append before signalling; it never returns a tool result before the kill.
 * The caller owns `root` and its cleanup, so a recovered profile can also be opened in the desktop.
 */
export async function restartRecoveryCheck(bin, root) {
  // The shell may be Bash or PowerShell. Quote the Node executable as one literal argument on either platform.
  const node =
    process.platform === 'win32'
      ? `& '${process.execPath.replaceAll("'", "''")}'`
      : `'${process.execPath.replaceAll("'", "'\\''")}'`;
  const provider = await startScriptedProvider({
    tool: 'shell',
    args: JSON.stringify({ command: `${node} append-and-hold.cjs`, timeout_ms: HANG_MS }),
  });
  const config = scriptedConfig(provider);
  const extraEnv = { MIXDOG_DAEMON_SKIP_MEMORY: '1' };
  let core;
  let result;
  let failure;
  try {
    core = await startCore({
      staged: stagedCopy(bin),
      root,
      config,
      extraEnv,
      readyTimeoutMs: HANG_MS,
      prepare(paths) {
        writeFileSync(
          join(paths.workspace, 'append-and-hold.cjs'),
          [
            "const fs = require('node:fs');",
            "const fd = fs.openSync('effects.txt', 'a');",
            "fs.writeSync(fd, 'once\\n'); fs.fsyncSync(fd); fs.closeSync(fd);",
            "fs.writeFileSync('applied', 'ready');",
            'setInterval(() => {}, 60_000);',
          ].join('\n')
        );
      },
    });
    // A user-visible thread lets the same recovered profile be inspected in the desktop.
    const threadId = await startThread(core, { provider: CUSTOM, model: 'smoke' }, true);
    result = { threadId, dataDir: core.paths.dataDir };
    const effect = join(core.paths.workspace, 'effects.txt');
    const applied = join(core.paths.workspace, 'applied');
    let witness;
    const changed = new Promise((resolveApplied) => {
      witness = watch(core.paths.workspace, () => {
        if (existsSync(applied)) resolveApplied();
      });
      if (existsSync(applied)) resolveApplied();
    });
    try {
      await within(
        core.call('turn/start', { threadId, input: { prompt: 'run the append fixture', options: {} } }),
        HANG_MS,
        'starting the append'
      );
      await within(changed, HANG_MS, 'the shell fsyncing its append');
    } finally {
      witness.close();
    }
    assert.equal(readFileSync(effect, 'utf8'), 'once\n', 'the actual shell applied the append once');
    result.appendCount = 1;
    assert.equal(provider.requests.length, 1, 'the shell has not returned its result to the model');
    const before = await within(
      core.call('thread/modelMessages/list', { threadId, start: 0, limit: 50 }), HANG_MS, 'reading before the crash'
    );
    assert.equal(
      before.messages.filter((m) => m.role === 'tool').length,
      0,
      'no tool result was saved before the kill'
    );
    assert.equal(core.alive(), true, 'the process tree is still running before the forced kill');
    const killed = await core.crash();
    result.killed = killed;
    assert.equal(core.alive(), false, 'the forced kill finished before reopening');
    const discovery = join(core.paths.runtimeRoot, 'daemon.json');
    core = null;
    // The daemon was killed, so its discovery document can still advertise the old port. All session files stay intact.
    rmSync(discovery, { force: true });
    core = await startCore({ staged: stagedCopy(bin), root, config, extraEnv, readyTimeoutMs: HANG_MS });
    await within(core.client.resumeThread(threadId, { lastItems: 50 }), HANG_MS, 'reopening the crashed thread');
    assert.equal(
      await within(core.client.whenThreadSettled(threadId), HANG_MS, 'receiving the recovered snapshot'),
      true
    );
    const after = await within(
      core.call('thread/modelMessages/list', { threadId, start: 0, limit: 50 }), HANG_MS, 'reading recovered messages'
    );
    const results = after.messages.filter((m) => m.role === 'tool');
    assert.equal(results.length, 1, 'the interrupted call has exactly one recovered result');
    const unknown = results[0].content;
    result.result = unknown;
    assert.match(unknown, /^\[status: cancel-unconfirmed\]\n/, 'a restart cannot confirm a tool cancellation');
    assert.match(unknown, /No result was saved before the restart\. Changes may already have taken effect\./);
    const items = core.client.store.thread(threadId)?.state.items ?? [];
    assert.equal(
      items.filter((item) => item.kind === 'tool' && item.result === unknown).length,
      1,
      'the snapshot shows the same unknown result once'
    );
    assert.equal(
      items.filter((item) => item.kind === 'turndone' && item.status === 'cancelled').length,
      1,
      'the interrupted turn ends once'
    );
    assert.equal(readFileSync(effect, 'utf8'), 'once\n', 'reopening did not repeat the side effect');
    assert.equal(provider.requests.length, 1, 'reopening did not call the provider or repeat the tool');

    await within(
      core.call('turn/start', { threadId, input: { prompt: 'check the current state before continuing', options: {} } }),
      HANG_MS,
      'continuing after the restart'
    );
    const resumed = JSON.parse((await within(provider.toolResult, HANG_MS, 'the resumed model request')).body);
    assert.equal(
      resumed.messages.filter((m) => m.role === 'tool' && m.content === unknown).length,
      1,
      'the provider receives the same unknown result'
    );
    assert.ok(
      resumed.messages.some((m) =>
        typeof m.content === 'string' && m.content.includes('check the current state') &&
        m.content.includes('Retry only if you can confirm the action was not applied and is no longer running')
      ),
      'the provider receives the state-check and conditional retry instruction'
    );
    await core.stop();
    core = null;
    assert.equal(readFileSync(effect, 'utf8'), 'once\n', 'continuing did not reapply the completed append');
  } catch (error) {
    failure = new Error(`${error.message}\n${core?.tail() ?? ''}`, { cause: error });
  }
  try {
    if (core) await core.crash();
  } catch (error) {
    failure = failure ? new AggregateError([failure, error], `${failure.message}; cleanup failed: ${error.message}`) : error;
  }
  await provider.close();
  if (failure) throw Object.assign(failure, { recovery: result });
  return result;
}

/** The stable fields of the row the core writes for this scripted failure; the per-run fields are checked against the run itself. */
const EXPECTED_ROW = {
  iteration: 1,
  tool_name: 'read',
  tool_kind: 'builtin',
  result_kind: 'error',
  category: 'runtime/failure',
  agent: 'lead',
  model: 'smoke',
  tool_args: null,
  error_first_line: 'Error: read requires "path" (or alias file_path).',
  error_preview: 'Error: read requires "path" (or alias file_path).',
  result_bytes_est: 49,
  result_lines_est: 1,
};
/**
 * The verdict on the spool after the scripted failure: exactly one row, and it is the provoked call's. Every stable field
 * is compared to EXPECTED_ROW, and the per-run values
 * (`session_id`, `cwd`, `ts`, `tool_ms`) to this run's own thread, workspace and clock. `rows` is null when no spool file exists.
 * @param {string[]|null} rows
 * @param {{ sessionId: string, cwd: string, startedAt: number, endedAt: number }} run
 */
export function judgeToolFailureRows(rows, run) {
  if (!rows?.length) {
    throw new Error(
      `the core wrote ${rows ? 'an empty' : 'no'} history/tool-failures.jsonl for the scripted failure (read with no path -> 'read requires "path"'): its tool-failure writer ` +
        `(AgentTrace::append_tool_failure at the tool-failure call sites) did not record the failed call. Owner: ${OWNER}. smoke-loop's tool-failure check is NOT covered`
    );
  }
  if (rows.length !== 1)
    throw new Error(
      `expected exactly the one provoked tool-failure row, found ${rows.length}:\n${rows.join('\n').slice(0, 800)}`
    );
  const row = JSON.parse(rows[0]);
  const differs = [];
  const keys = [...Object.keys(EXPECTED_ROW), 'ts', 'session_id', 'cwd', 'tool_ms'].sort();
  if (JSON.stringify(Object.keys(row).sort()) !== JSON.stringify(keys))
    differs.push(`keys ${JSON.stringify(Object.keys(row).sort())} (expected: ${JSON.stringify(keys)})`);
  for (const key of Object.keys(EXPECTED_ROW)) {
    if (JSON.stringify(row[key]) !== JSON.stringify(EXPECTED_ROW[key]))
      differs.push(`${key} ${JSON.stringify(row[key])} (expected: ${JSON.stringify(EXPECTED_ROW[key])})`);
  }
  if (row.session_id !== run.sessionId)
    differs.push(`session_id ${JSON.stringify(row.session_id)} (this run's thread: ${run.sessionId})`);
  if (row.cwd !== run.cwd) differs.push(`cwd ${JSON.stringify(row.cwd)} (this run's workspace: ${run.cwd})`);
  if (!Number.isFinite(row.ts) || row.ts < run.startedAt || row.ts > run.endedAt)
    differs.push(`ts ${row.ts} (outside this run: ${run.startedAt}..${run.endedAt})`);
  if (!Number.isFinite(row.tool_ms) || row.tool_ms < 0) differs.push(`tool_ms ${JSON.stringify(row.tool_ms)}`);
  if (differs.length)
    throw new Error(
      `the tool-failure row is not the provoked call's; it differs from the expected row in: ${differs.join('; ')}`
    );
  return row;
}
// The module's own URL is the real path: a script named through a linked directory or drive is compared resolved too.
if (
  process.argv[1] &&
  existsSync(process.argv[1]) &&
  realpathSync(resolve(process.argv[1])) === fileURLToPath(import.meta.url)
) {
  const arg = (name, fallback) =>
    process.argv.includes(name) ? process.argv[process.argv.indexOf(name) + 1] : fallback;
  const bin = resolve(arg('--mixdogd'));
  const until = Date.now() + Number(arg('--loop', 0));
  const problems = [];
  let runs = 0;
  do {
    const { firstLaunchMs, servingMs, answeredMs, exit, exitMs, phases } = await bootOnce(bin);
    runs += 1;
    console.log(
      `run ${runs}: first launch (--version) ${firstLaunchMs.toFixed(0)}ms; spawn to serving+connected ${servingMs.toFixed(0)}ms, to first answered thread + status ${answeredMs.toFixed(0)}ms, to stopped and exited ${exitMs.toFixed(0)}ms`
    );
    const ready = phases.find((mark) => mark.phase === 'daemon-ready');
    console.log(
      `  daemon marks: ready ${ready ? `${ready.ms}ms after serve entry` : 'not logged'}; slowest steps: ${
        slowestBootSteps(phases)
          .map(({ step, ms }) => `${step} ${ms.toFixed(0)}ms`)
          .join(', ') || 'none logged'
      }`
    );
    const boot = judgeBoot(phases, exit);
    if (boot.length) {
      problems.push(...boot.map((problem) => `run ${runs}: ${problem}`));
      break;
    }
  } while (Date.now() < until);
  try {
    const row = await toolFailureCheck(bin);
    console.log(`tool-failure check: exactly one row, ${row.tool_name} ${row.result_kind}`);
  } catch (error) {
    problems.push(error.message);
  }
  const recoveryRoot = mkdtempSync(join(tmpdir(), 'mixdog-restart-smoke-'));
  try {
    const recovered = await restartRecoveryCheck(bin, recoveryRoot);
    console.log(`crash-recovery check: unknown outcome in messages and snapshot, append count ${recovered.appendCount}`);
  } catch (error) {
    problems.push(error.message);
  } finally {
    rmSync(recoveryRoot, { recursive: true, force: true });
  }
  if (problems.length) {
    for (const problem of problems) console.error(`FAILED: ${problem}`);
    process.exit(1);
  }
  console.log(`mixdogd boot smoke passed (${runs} run${runs === 1 ? '' : 's'})`);
}
