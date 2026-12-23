import assert from 'node:assert/strict';
import { execFile, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import test, { afterEach } from 'node:test';
import { loadComputerSource } from './native-assets.ts';
import { FOREGROUND_LOCK_LINE_PREFIX, FOREGROUND_LOCK_REPLY_PREFIX } from './foreground-lock-host.ts';

// The worker's side of the lease (MixForegroundLock.cs) over a real pipe
// standing in for its stdin, with the host's answers written into it.
const SCRIPT = String.raw`
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition ([IO.File]::ReadAllText($env:LOCK_SOURCE) + [Environment]::NewLine + @'
public static class LeaseFixture {
  public static int UnlockMode; // 0: the unlock succeeds; 1: it answers false; 2: it throws
  public static bool LockRefused;
  public static int UnlockCalls;
  public static void RefuseOwnLock() { MixForegroundLock.Native = delegate(uint code) { return false; }; }
  public static void GrantOwnLock(int unlockMode) {
    UnlockMode = unlockMode;
    LockRefused = false;
    MixForegroundLock.Native = delegate(uint code) {
      if (code == 1) return !LockRefused;
      UnlockCalls++;
      if (UnlockMode == 2) throw new System.Exception("unlock failed");
      return UnlockMode == 0;
    };
  }
  public static void UseHost() { MixForegroundLock.Host = new MixForegroundLockHost(); }
  static readonly object requestSync = new object();
  static int requests;
  static int fedAt;
  // Called once the call a Feed answers has returned: if that call wrote no
  // request, the answer would never be sent, so fail instead of blocking.
  public static void Expect() {
    lock (requestSync) {
      if (requests == fedAt) throw new System.InvalidOperationException("the worker wrote no request for the fed answer");
    }
  }
  sealed class RequestWatcher : System.IO.TextWriter {
    readonly System.IO.TextWriter inner;
    public RequestWatcher(System.IO.TextWriter inner) { this.inner = inner; }
    public override System.Text.Encoding Encoding { get { return inner.Encoding; } }
    public override void Write(char value) { inner.Write(value); }
    public override void Write(string value) { inner.Write(value); }
    public override void WriteLine(string value) {
      inner.WriteLine(value);
      if (value != null && value.StartsWith(MixForegroundLockHost.LinePrefix)) {
        lock (requestSync) { requests++; System.Threading.Monitor.PulseAll(requestSync); }
      }
    }
    public override void Flush() { inner.Flush(); }
  }
  public static void WatchRequests() { System.Console.SetOut(new RequestWatcher(System.Console.Out)); }
  // Writes the lines into the worker's stdin once the next request line has
  // been written, so the host's answer never precedes the wait it answers.
  public static void Feed(System.IO.Stream pipe, string[] lines) {
    int seen;
    lock (requestSync) { seen = requests; fedAt = seen; }
    var thread = new System.Threading.Thread(delegate () {
      lock (requestSync) { while (requests == seen) System.Threading.Monitor.Wait(requestSync); }
      byte[] bytes = System.Text.Encoding.UTF8.GetBytes(string.Join("\n", lines) + "\n");
      pipe.Write(bytes, 0, bytes.Length);
      pipe.Flush();
    });
    thread.IsBackground = true;
    thread.Start();
  }
}
'@)
$server = New-Object System.IO.Pipes.AnonymousPipeServerStream([System.IO.Pipes.PipeDirection]::Out)
$client = New-Object System.IO.Pipes.AnonymousPipeClientStream([System.IO.Pipes.PipeDirection]::In, $server.ClientSafePipeHandle)
$stdin = New-Object MixWorkerInput ($client)
$p = $env:REPLY_PREFIX
function At($offset) { return ([MixLeaseClock]::Now() + $offset).ToString('0.000', [Globalization.CultureInfo]::InvariantCulture) }
function Facts() { $copy = @{}; foreach ($key in [MixForegroundLock]::LastFacts.Keys) { $copy[$key] = [MixForegroundLock]::LastFacts[$key] }; return $copy }
$rows = [ordered]@{}
[LeaseFixture]::WatchRequests(); [LeaseFixture]::RefuseOwnLock(); [LeaseFixture]::UseHost()
# Every wait below but the unanswered one ends on its answer, however late the
# machine delivers it, and no hold but the last reaches its deadline.
[MixForegroundLockHost]::AnswerTimeoutMs = 60000
# Only the answer naming this request counts; a command line between them
# still reaches the request loop.
$deadline = At 600000
[LeaseFixture]::Feed($server, @(
  "$($p)ack 99 1 5 locked $deadline",
  "$($p)ack 7 2 5 locked $deadline",
  "$($p)released 7 1 5 released",
  "$($p)ack 7 x 5 locked $deadline",
  "$p",
  '{"id":7,"action":"snapshot"}',
  "$($p)ack 7 1 12 locked $deadline"
))
$locked = [MixForegroundLock]::Acquire(100, 7)
[LeaseFixture]::Expect()
$rows.matching =@{ locked = $locked; held = [MixForegroundLock]::Held; facts = (Facts); command = $stdin.ReadLine() }
# A release answer for another lease is ignored; the one naming lease 12 ends it.
[LeaseFixture]::Feed($server, @("$($p)released 7 1 13 released", "$($p)released 7 1 12 released"))
$rows.matching.release = [MixForegroundLock]::Release()
[LeaseFixture]::Expect()
$rows.matching.again = [MixForegroundLock]::Release()
# Nothing naming the request in time: no lock, and an unanswered release is
# no_ack, since the host may still hold a lease it granted late.
[MixForegroundLockHost]::AnswerTimeoutMs = 250
[LeaseFixture]::Feed($server, @("$($p)ack 7 3 14 locked $(At 600000)", '{"id":8,"action":"snapshot"}'))
$locked = [MixForegroundLock]::Acquire(100, 7)
[LeaseFixture]::Expect()
$rows.unanswered = @{ locked = $locked; held = [MixForegroundLock]::Held; release = [MixForegroundLock]::Release(); facts = (Facts) }
# The command behind it says the misnamed answer was read: it cannot meet the
# next request, whose sequence it names.
$null = $stdin.ReadLine()
[MixForegroundLockHost]::AnswerTimeoutMs = 60000
# A lease whose deadline passed before its answer arrived protects nothing.
[LeaseFixture]::Feed($server, @("$($p)ack 7 3 15 locked $(At -1)"))
$locked = [MixForegroundLock]::Acquire(100, 7)
[LeaseFixture]::Expect()
[LeaseFixture]::Feed($server, @("$($p)released 7 3 15 released"))
$rows.expired = @{ locked = $locked; release = [MixForegroundLock]::Release(); facts = (Facts) }
[LeaseFixture]::Expect()
# The worker's own lock: an unlock that answers false is unknown, one that
# throws is failed, and only a successful one is released.
foreach ($mode in 0, 1, 2) {
  [LeaseFixture]::GrantOwnLock($mode)
  $locked = [MixForegroundLock]::Acquire(600000, 7)
  $rows["own$mode"] = @{ locked = $locked; release = [MixForegroundLock]::Release(); facts = (Facts) }
}
# A failed own unlock leaves the hold open: the next Release retries it rather
# than returning the cached result.
$first = [MixForegroundLock]::Release()
[LeaseFixture]::UnlockMode = 0
$rows.retry = @{ first = $first; second = [MixForegroundLock]::Release(); third = [MixForegroundLock]::Release() }
# A false unlock (Windows lifted the lock on the user's Alt key or click) ends
# the hold: the next request without the foreground right reaches the host lease.
[LeaseFixture]::GrantOwnLock(1)
$null = [MixForegroundLock]::Acquire(600000, 7)
$falseRelease = [MixForegroundLock]::Release()
[LeaseFixture]::LockRefused = $true
[LeaseFixture]::Feed($server, @("$($p)ack 7 4 21 locked $(At 600000)"))
$locked = [MixForegroundLock]::Acquire(100, 7)
[LeaseFixture]::Expect()
$hostFacts = Facts
[LeaseFixture]::Feed($server, @("$($p)released 7 4 21 released"))
$rows.afterFalse = @{ release = $falseRelease; locked = $locked; facts = $hostFacts; hostRelease = [MixForegroundLock]::Release() }
[LeaseFixture]::Expect()
# The next request retries it too, before anything new starts...
[LeaseFixture]::GrantOwnLock(2)
$null = [MixForegroundLock]::Acquire(600000, 7)
$failedRelease = [MixForegroundLock]::Release()
$old = [MixForegroundLock]::LastFacts
[LeaseFixture]::UnlockMode = 0
$calls = [LeaseFixture]::UnlockCalls
$locked = [MixForegroundLock]::Acquire(600000, 7)
$rows.nextRequest = @{ failed = $failedRelease; locked = $locked; retried = ([LeaseFixture]::UnlockCalls - $calls);
  oldRelease = $old['release']; oldBy = $old['released_by']; release = [MixForegroundLock]::Release() }
# ...and while that retry still fails and no new lock proves the old one gone,
# nothing new starts.
[LeaseFixture]::GrantOwnLock(2)
$null = [MixForegroundLock]::Acquire(600000, 7)
$null = [MixForegroundLock]::Release()
[LeaseFixture]::LockRefused = $true
$locked = [MixForegroundLock]::Acquire(600000, 7)
$rows.stillOpen = @{ locked = $locked; facts = (Facts) }
[LeaseFixture]::GrantOwnLock(0)
$locked = [MixForegroundLock]::Acquire(50, 7)
while (-not [MixForegroundLock]::LastFacts['released_by']) { Start-Sleep -Milliseconds 10 }
$rows.deadline = @{ locked = $locked; held = [MixForegroundLock]::Held; release = [MixForegroundLock]::Release(); facts = (Facts) }
[Console]::Out.WriteLine('@@RESULT@@' + ($rows | ConvertTo-Json -Compress -Depth 5))
`;

const windowsOnly = { skip: process.platform !== 'win32' && 'Windows only' };

let session;
let directory = null;
let program = null;
// The session is over once its first test is, also when that test timed out and never resumed.
afterEach(async () => {
  if (program?.exitCode === null && program.signalCode === null) {
    const closed = once(program, 'close');
    spawnSync('taskkill', ['/PID', String(program.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' });
    await closed;
  }
  if (directory) await rm(directory, { recursive: true, force: true });
  directory = null;
});
function runSession() {
  session ??= (async () => {
    directory = await mkdtemp(join(tmpdir(), 'mixdog-lease-worker-'));
    const source = loadComputerSource('MixForegroundLock.cs');
    const answerTimeout = 'public const int AnswerTimeoutMs = 250;';
    assert.ok(source.includes(answerTimeout));
    await writeFile(
      join(directory, 'lock.cs'),
      source.replace(answerTimeout, 'public static int AnswerTimeoutMs = 250;')
    );
    await writeFile(join(directory, 'test.ps1'), SCRIPT);
    const run = promisify(execFile)(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', join(directory, 'test.ps1')],
      {
        windowsHide: true,
        env: { ...process.env, LOCK_SOURCE: join(directory, 'lock.cs'), REPLY_PREFIX: FOREGROUND_LOCK_REPLY_PREFIX },
      }
    );
    program = run.child;
    const { stdout } = await run;
    const lines = stdout.split(/\r?\n/);
    const rows = JSON.parse(lines.find((line) => line.startsWith('@@RESULT@@')).slice('@@RESULT@@'.length));
    const requests = lines
      .filter((line) => line.startsWith(FOREGROUND_LOCK_LINE_PREFIX))
      .map((line) => JSON.parse(line.slice(FOREGROUND_LOCK_LINE_PREFIX.length)));
    return { rows, requests };
  })();
  return session;
}

test(
  'each lease request names the in-flight action, a fresh sequence and, for a release, the lease',
  windowsOnly,
  async () => {
    const { requests } = await runSession();
    assert.deepEqual(
      requests.map(({ op, action, seq, lease, hold_ms }) => [op, action, seq, lease ?? hold_ms]),
      [
        ['acquire', 7, 1, 100],
        ['release', 7, 1, 12],
        ['acquire', 7, 2, 100],
        ['release', 7, 2, 0],
        ['acquire', 7, 3, 100],
        ['release', 7, 3, 15],
        ['acquire', 7, 4, 100],
        ['release', 7, 4, 21],
      ]
    );
    assert.ok(requests.filter(({ op }) => op === 'acquire').every(({ answer_by }) => answer_by > 0));
  }
);

test('an answer naming the request and lease holds the lock as the host and releases it', windowsOnly, async () => {
  const { matching } = (await runSession()).rows;
  assert.deepEqual(
    [matching.locked, matching.held, matching.facts.holder, matching.facts.lease],
    [true, true, 'host', 12]
  );
  assert.equal(matching.command, '{"id":7,"action":"snapshot"}');
  assert.deepEqual([matching.release, matching.again, matching.facts.host_answer], ['released', 'released', 'locked']);
});

test('a request the host never answers takes no lock', windowsOnly, async () => {
  const { unanswered } = (await runSession()).rows;
  assert.deepEqual([unanswered.locked, unanswered.held, unanswered.release], [false, false, 'no_ack']);
  assert.deepEqual([unanswered.facts.host_answer, unanswered.facts.holder], ['no_answer', 'none']);
});

test('an answer past its deadline on arrival takes no lock', windowsOnly, async () => {
  const { expired } = (await runSession()).rows;
  assert.deepEqual(
    [expired.locked, expired.facts.host_answer, expired.release],
    [false, 'expired_on_arrival', 'released']
  );
});

test(
  'a worker-owned hold reports released, unknown after a false unlock, failed after a throwing one',
  windowsOnly,
  async () => {
    const { own0, own1, own2 } = (await runSession()).rows;
    assert.deepEqual([own0.locked, own0.release, own0.facts.holder], [true, 'released', 'worker']);
    assert.deepEqual([own1.release, own1.facts.unlock_attempts], ['unknown', 3]);
    assert.deepEqual([own2.release, own2.facts.unlock_attempts], ['failed', 3]);
  }
);

test('a hold ends at its own deadline when never released', windowsOnly, async () => {
  const { deadline } = (await runSession()).rows;
  assert.deepEqual(
    [deadline.locked, deadline.held, deadline.release, deadline.facts.released_by],
    [true, false, 'released', 'deadline']
  );
});

test('a false unlock ends the worker hold so the next refused request gets the host lease', windowsOnly, async () => {
  const { afterFalse } = (await runSession()).rows;
  assert.deepEqual(
    [afterFalse.release, afterFalse.locked, afterFalse.facts.holder, afterFalse.facts.lease, afterFalse.hostRelease],
    ['unknown', true, 'host', 21, 'released']
  );
  assert.equal(afterFalse.facts.stale_release, undefined);
});

test('after an unlock call throws, each later release retries until one succeeds', windowsOnly, async () => {
  const { retry } = (await runSession()).rows;
  assert.deepEqual([retry.first, retry.second, retry.third], ['failed', 'released', 'released']);
});

test('the next request retries an unproven unlock first, on the request that held it', windowsOnly, async () => {
  const { nextRequest } = (await runSession()).rows;
  assert.deepEqual(
    [
      nextRequest.failed,
      nextRequest.retried,
      nextRequest.oldRelease,
      nextRequest.oldBy,
      nextRequest.locked,
      nextRequest.release,
    ],
    ['failed', 1, 'released', 'retry', true, 'released']
  );
});

test('an unproven unlock not superseded by a granted lock starts nothing new', windowsOnly, async () => {
  const { stillOpen } = (await runSession()).rows;
  assert.deepEqual(
    [stillOpen.locked, stillOpen.facts.worker_error, stillOpen.facts.stale_release],
    [false, 'already_held', 'failed']
  );
});
