import type { Snapshot } from './desktop-types';
import { t } from './i18n';
import { timeMs } from './transcript-primitives';

export type JobKind = 'shell' | 'agent';
export type JobRow = {
  key: string;
  kind: 'shell';
  /** The shell command. */
  label: string;
  startedAt: number;
  /** A shell job that already exited and stays listed until dismissed. */
  finished?: boolean;
  /** Finished shell: exit code, null when it ended without one. */
  exitCode?: number | null;
  /** Finished shell: terminal status (completed, failed, cancelled…). */
  status?: string;
  /** Finished shell: epoch ms it ended; 0 when unknown. */
  finishedAt?: number;
  /** Finished shell whose result the core delivered to the conversation. */
  delivered?: true;
  /** Finished shell whose completion notice is not pending and will never be sent. */
  undeliverable?: true;
  /** Shell job id (what stopping addresses). */
  taskId?: string;
  /** Shell working directory; '' when unknown. */
  cwd?: string;
  /** Killed, but its processes are not confirmed gone: the folder stays held
   *  until they are, or until the user releases it. */
  terminationUnconfirmed?: boolean;
};

/** Where a Stop (or Release) request stands; absent before the user acted.
 *  'unconfirmed': the kill was delivered but the processes are not yet
 *  confirmed gone; they keep being terminated. */
export type ShellStopState = 'stopping' | 'unconfirmed' | 'failed' | undefined;
export type ShellRowAction = 'stop' | 'stopping' | 'retry' | 'dismiss' | 'release';

/** The one button a shell row offers: a finished row can only be dismissed;
 *  a row whose termination is unconfirmed offers "Release anyway"; a running
 *  one is stopped. Either request shows it is in flight, or offers a retry. */
export function shellRowAction(
  row: Pick<JobRow, 'finished' | 'terminationUnconfirmed'>,
  stop: ShellStopState
): ShellRowAction {
  if (row.finished) return 'dismiss';
  if (stop === 'stopping' || stop === 'unconfirmed') return 'stopping';
  if (stop === 'failed') return 'retry';
  return row.terminationUnconfirmed ? 'release' : 'stop';
}

/** How a Stop request ended for its row. 'done': the job is stopped, or had
 *  already ended — either way the row waits for the host to report the job's
 *  terminal state, and a job that was over is never shown as a failed stop. */
export function shellStopOutcome(
  result: { stopped?: boolean; unconfirmed?: boolean; finished?: boolean } | null | undefined
): 'done' | 'unconfirmed' | 'failed' {
  if (result?.stopped === true || result?.finished === true) return 'done';
  return result?.unconfirmed === true ? 'unconfirmed' : 'failed';
}

/** A finished shell that exited cleanly: exit code 0, neither failed nor stopped. */
export function shellFinishedOk(row: Pick<JobRow, 'status' | 'exitCode'>): boolean {
  return row.exitCode === 0 && row.status !== 'failed' && row.status !== 'cancelled';
}

/** A finished shell's status in words: stopped, ended (exit 0) or failed. */
export function shellFinishedLabel(row: Pick<JobRow, 'status' | 'exitCode'>): string {
  if (row.status === 'cancelled') return t('Island: Stopped');
  return shellFinishedOk(row) ? t('Island: Exited') : t('Failed');
}

/** The finished rows whose result the core delivered, or will never deliver. */
export function concludedShellRows(rows: readonly JobRow[]): JobRow[] {
  return rows.filter((row) => row.finished === true && (row.delivered === true || row.undeliverable === true));
}

/** A statement that only waits or prepares the ones after it: a sleep, a change of folder, shell options, or a
 *  variable set to a literal (a substitution, or a PowerShell value that is a bare word, runs a command). */
const SETUP_STATEMENT =
  /^(?:(?:start-sleep|sleep|cd|chdir|pushd|set-location|push-location|set-strictmode|set|export)(?:\s(?:'[^']*'|"[^"`(]*"|[^'"`(])*)?|\$(?:env:\w+|\w+preference)\s*=\s*(?:'[^']*'|"[^"`(]*"|-?\d[\w.]*|\$(?:true|false|null|env:\w+)))$/i;

/** A shell command's title for its row: the first command that does its work (set-up before it is passed over),
 *  without what it is piped, chained or redirected into. Quoted text is never cut. */
export function shellCommandTitle(command: string): string {
  let quote = '';
  for (let index = 0; index < command.length; index += 1) {
    const char = command[index];
    if (quote) {
      if (char === quote) quote = '';
    } else if (char === '"' || char === "'") {
      quote = char;
    } else if (char === '|' || char === ';' || char === '>' || char === '\n' || command.startsWith('&&', index)) {
      // A redirect names its stream just before the mark (2>&1).
      const end = char === '>' && /\s\d$/.test(command.slice(0, index)) ? index - 1 : index;
      const statement = command.slice(0, end).trim();
      const next = char === ';' || char === '\n' || char === '&' ? command.slice(index).replace(/^[;&\s]+/, '') : '';
      if (next && SETUP_STATEMENT.test(statement)) return shellCommandTitle(next);
      return statement || command;
    }
  }
  return command;
}

/** The shell row keys a dismissal may prune against: only a real lane's shell
 *  status is authoritative, never a stored transcript preview or no lane. */
export function listedShellKeys(
  lane: { transcriptPreview?: true } | null | undefined,
  rows: readonly JobRow[]
): ReadonlySet<string> | null {
  return lane && lane.transcriptPreview !== true ? new Set(rows.map((row) => row.key)) : null;
}

/** Running shell jobs newest first, then finished shells (not in `dismissed`,
 *  newest finish first). Agents are listed from the agent pool instead. */
export function backgroundJobRows(snapshot: Snapshot, dismissed: ReadonlySet<string> = new Set()): JobRow[] {
  const finishedShell = (snapshot.shellJobs?.finished ?? [])
    .map((job, index) => ({
      key: `shell:${String(job.taskId || job.task_id || index)}`,
      kind: 'shell' as const,
      label: String(job.command || '').trim(),
      startedAt: timeMs(job.startedAt),
      finished: true,
      exitCode: Number.isInteger(job.exitCode) ? (job.exitCode as number) : null,
      status: String(job.status || ''),
      finishedAt: timeMs(job.finishedAt),
      taskId: String(job.taskId || job.task_id || ''),
      cwd: String(job.cwd || ''),
      ...(job.delivered === true ? { delivered: true as const } : {}),
      ...(job.undeliverable === true ? { undeliverable: true as const } : {}),
    }))
    .filter((row) => !dismissed.has(row.key))
    .sort((a, b) => b.finishedAt - a.finishedAt);
  const shell = (snapshot.shellJobs?.jobs ?? [])
    .map((job, index) => ({
      key: `shell:${String(job.taskId || job.task_id || index)}`,
      kind: 'shell' as const,
      label: String(job.command || '').trim(),
      startedAt: timeMs(job.startedAt),
      taskId: String(job.taskId || job.task_id || ''),
      cwd: String(job.cwd || ''),
      ...(job.terminationUnconfirmed === true ? { terminationUnconfirmed: true } : {}),
    }))
    .sort((a, b) => b.startedAt - a.startedAt);
  return [...shell, ...finishedShell];
}

/** Half of the commands that move to the background on their own end within three seconds: a shell is listed once its
 *  command has run this long, so those do not appear only to vanish. */
export const SHELL_LISTED_AFTER_MS = 5000;

/** The rows to list, and when the next one joins them (0 when none will): a command that ended sooner never does. A held
 *  folder is always listed: only the user can release it. */
export function listedShellRows(rows: JobRow[], now: number): { rows: JobRow[]; nextAt: number } {
  const listedAt = (row: JobRow) => (row.terminationUnconfirmed ? 0 : row.startedAt + SHELL_LISTED_AFTER_MS);
  const listed = rows.filter((row) => listedAt(row) <= (row.finishedAt || now));
  if (listed.length === rows.length) return { rows, nextAt: 0 };
  const waiting = rows.filter((row) => !row.finishedAt && listedAt(row) > now);
  return { rows: listed, nextAt: waiting.length ? Math.min(...waiting.map(listedAt)) : 0 };
}

/** How long a running shell that left the host's running list may wait for its
 *  finished record before it is dropped. */
export const SHELL_FINISH_GRACE_MS = 2000;

export type ShellRowRetention = {
  /** The running rows of the last frame. */
  running: ReadonlyMap<string, JobRow>;
  /** Running rows that left the running list without a finished record yet. */
  grace: ReadonlyMap<string, { row: JobRow; since: number }>;
};

export const EMPTY_SHELL_ROW_RETENTION: ShellRowRetention = { running: new Map(), grace: new Map() };

/** The host drops a job from its running list a beat before the finished
 *  record arrives. Keep such a job (still as running) until a row with its key
 *  shows up, or `graceMs` pass. `expiresAt` is when the earliest kept row
 *  lapses (0 when none is kept). */
export function retainVanishedShellRows(
  retention: ShellRowRetention,
  rows: JobRow[],
  now: number,
  graceMs: number = SHELL_FINISH_GRACE_MS
): { rows: JobRow[]; retention: ShellRowRetention; expiresAt: number } {
  const present = new Set(rows.map((row) => row.key));
  const grace = new Map<string, { row: JobRow; since: number }>();
  for (const [key, entry] of retention.grace) {
    if (!present.has(key) && now - entry.since < graceMs) grace.set(key, entry);
  }
  for (const [key, row] of retention.running) {
    if (!present.has(key) && !grace.has(key) && !retention.grace.has(key)) grace.set(key, { row, since: now });
  }
  const running = new Map(rows.filter((row) => !row.finished).map((row) => [row.key, row]));
  if (grace.size === 0) return { rows, retention: { running, grace }, expiresAt: 0 };
  const kept = [...grace.values()].map((entry) => entry.row);
  const merged = [
    ...[...rows.filter((row) => !row.finished), ...kept].sort((a, b) => b.startedAt - a.startedAt),
    ...rows.filter((row) => row.finished),
  ];
  const expiresAt = Math.min(...[...grace.values()].map((entry) => entry.since + graceMs));
  return { rows: merged, retention: { running, grace }, expiresAt };
}
