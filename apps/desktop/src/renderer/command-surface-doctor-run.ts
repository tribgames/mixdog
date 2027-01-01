// The checks and repairs of the Doctor card, beside the card: closing it ends no repair, and the next card shows where
// they are.
import type { DesktopCapability } from '../shared/contract';
import type { SurfaceApi } from './command-surface-cache';
import { caughtNotice, errorWording, type ScreenNotice, WordedError } from './ErrorNotice';
import { t } from './i18n';
import { record } from './record-utils';

/** Two are this side's. `page`: a check no issue speaks for, whose command names the page that fixes it. `none`: a fix
 *  only a newer core knows. */
type DoctorFix = 'repair' | 'signIn' | 'model' | 'storage' | 'page' | 'none';

export interface DoctorIssue {
  id: string;
  /** The core's English text, a catalog key, and its slots' values. */
  text: string;
  args: Record<string, string>;
  fix: DoctorFix;
  /** The provider or MCP server to sign in to; the command of a `page`. */
  target: string;
  /** Its repair, or an installation that ends it, is going on. */
  pending: boolean;
  /** A `page` of a check that failed. */
  failed?: boolean;
}

export interface DoctorRow {
  issue: DoctorIssue;
  state: 'open' | 'busy' | 'failed' | 'solved';
  /** Why the repair failed. */
  reason: string;
}

export interface DoctorPart {
  id: string;
  label: string;
}

interface DoctorState {
  rows: readonly DoctorRow[];
  /** The parts that are fine; null until the checks have answered once. */
  healthy: readonly DoctorPart[] | null;
  /** The last checks answered, and nothing was repaired since. */
  confirmed: boolean;
  checking: boolean;
  repairing: boolean;
  error: ScreenNotice;
  /** The row whose repair or sign-in ended last. */
  ended: string;
}

const BLANK: DoctorState = {
  rows: [],
  healthy: null,
  confirmed: false,
  checking: false,
  repairing: false,
  error: '',
  ended: '',
};
const FIXES: readonly DoctorFix[] = ['repair', 'signIn', 'model', 'storage'];
/** As the built-in features follow an installation (settings/built-in-features-panel.tsx). */
const RECHECK_MS = 1_500;
/** The levels of a check that failed, and those an older core, which sends no issues, found something wrong with. */
const FAILED: readonly unknown[] = ['fail', 'absent'];
const WRONG: readonly unknown[] = [...FAILED, 'warn'];
/** The check an issue speaks for, where the two are named apart. */
const CHECK_OF: Record<string, string> = {
  signIn: 'providers',
  model: 'providers',
  mcpSignIn: 'mcp',
  localModel: 'localProvider',
  automations: 'automation',
  dataFolder: 'data',
};

function words(value: unknown): Pick<DoctorIssue, 'text' | 'args'> {
  const source = record(value);
  const args = Object.entries(record(source.args)).filter(
    (entry): entry is [string, string] => typeof entry[1] === 'string'
  );
  return { text: typeof source.text === 'string' ? source.text : '', args: Object.fromEntries(args) };
}

const named = (value: unknown) =>
  (Array.isArray(value) ? value : []).map(record).filter((entry) => typeof entry.id === 'string' && entry.id);

function reading(answer: unknown): { issues: DoctorIssue[]; healthy: DoctorPart[] } {
  const source = record(answer);
  if (source.busy === true) throw new WordedError(t('Another command is running. Try again when it finishes.'));
  if (!Array.isArray(source.checks)) throw new WordedError(t('No data available.'));
  const checks = named(source.checks);
  const part = (check: Record<string, unknown>) => ({ id: String(check.id), label: String(check.label || check.id) });
  const issues: DoctorIssue[] = named(source.issues).map((issue) => ({
    ...words(issue),
    id: String(issue.id),
    fix: FIXES.find((fix) => fix === issue.fix) ?? ('none' as const),
    target: String(issue.target || ''),
    pending: issue.pending === true,
  }));
  const covered = new Set(
    issues.map(({ id }) => {
      const kind = id.split(':', 1)[0];
      return CHECK_OF[kind] ?? kind;
    })
  );
  const shown = Array.isArray(source.issues) ? FAILED : WRONG;
  const uncovered: DoctorIssue[] = checks
    .filter((check) => shown.includes(check.level) && !covered.has(String(check.id)))
    .map((check) => ({
      id: part(check).id,
      text: part(check).label,
      args: {},
      fix: 'page' as const,
      target: String(record(check.fix).command || ''),
      pending: false,
      failed: FAILED.includes(check.level),
    }));
  return { issues: [...issues, ...uncovered], healthy: checks.filter((check) => check.level === 'ok').map(part) };
}

const fresh = (issue: DoctorIssue): DoctorRow => ({ issue, state: issue.pending ? 'busy' : 'open', reason: '' });
/** When the checks answer, and no repair is being asked for: one the core is still at. A sign-in waits for the checks. */
const pendingRepair = (row: DoctorRow) => row.state === 'busy' && row.issue.fix !== 'signIn';

/** The rows where they stand, each as the checks now find it; what is new comes after them. */
function settled(rows: readonly DoctorRow[], issues: readonly DoctorIssue[]): DoctorRow[] {
  const found = new Map(issues.map((issue) => [issue.id, issue]));
  const stood = rows.map((row): DoctorRow => {
    const issue = found.get(row.issue.id);
    if (!issue) return { ...row, state: 'solved', reason: '' };
    if (issue.pending) return fresh(issue);
    // The repair ended or said it worked, and the checks still find the problem.
    if (row.state === 'solved' || row.state === 'busy')
      return { issue, state: issue.fix === 'repair' ? 'failed' : 'open', reason: '' };
    return { ...row, issue };
  });
  const known = new Set(rows.map((row) => row.issue.id));
  return [...stood, ...issues.filter((issue) => !known.has(issue.id)).map(fresh)];
}

interface Doctor {
  /** A card opens; returns its closing. */
  attend(): () => void;
  check(): Promise<void>;
  repair(ids: readonly string[]): Promise<void>;
  signedIn(id: string): void;
  read(): DoctorState;
  subscribe(listener: () => void): () => void;
}

/** `kept`: where the cards of this connection find it, by session, as long as one shows it or it has something to show. */
function createDoctor(api: SurfaceApi, sessionId: string, kept: Map<string, Doctor>): Doctor {
  let state = BLANK;
  /** Only the answer of the last check asked for counts. */
  let asked = 0;
  const waiting: string[] = [];
  /** The repairs asked for here that the core goes on with. */
  const going = new Set<string>();
  let cards = 0;
  let recheck: ReturnType<typeof setTimeout> | undefined;
  const listeners = new Set<() => void>();
  const set = (next: Partial<DoctorState>) => {
    state = { ...state, ...next };
    for (const listener of listeners) listener();
  };
  const setRow = (id: string, next: Partial<DoctorRow>) =>
    set({ rows: state.rows.map((row) => (row.issue.id === id ? { ...row, ...next } : row)) });
  const call = async (capability: DesktopCapability, args: unknown[] = []) =>
    (await api.invokeCapability({ capability, args, ...(sessionId ? { sessionId } : {}) })).value;

  /** `keep`: the rows stay, and change where they are. Else the list is made anew once the answer is there.
   *  `quiet`: nobody asked for it, so neither its start nor its failure shows. */
  const check = async (keep = false, quiet = false) => {
    clearTimeout(recheck);
    asked += 1;
    const mine = asked;
    if (!quiet) set({ checking: true, error: '' });
    let next: Partial<DoctorState>;
    try {
      const { issues, healthy } = reading(await call('runDoctor'));
      const rows = keep ? settled(state.rows, issues) : issues.map(fresh);
      const followed = state.rows.filter(pendingRepair).map((row) => row.issue.id);
      const ended = rows.find((row) => followed.includes(row.issue.id) && !pendingRepair(row))?.issue.id;
      next = { healthy, rows, confirmed: true, error: '', ended: keep ? (ended ?? state.ended) : '' };
    } catch (reason) {
      // That the checks gave no answer ends no repair.
      const rows = state.rows.map(
        (row): DoctorRow => (row.state === 'busy' && !pendingRepair(row) ? { ...row, state: 'open' } : row)
      );
      next = quiet ? {} : { error: caughtNotice(reason), rows, healthy: state.healthy && [], confirmed: false };
    }
    if (mine !== asked) return;
    set({ ...next, checking: false });
    const pending = state.rows.filter(pendingRepair).map((row) => row.issue.id);
    for (const id of going) if (!pending.includes(id)) going.delete(id);
    if (going.size > 0 || (cards > 0 && pending.length > 0)) {
      recheck = setTimeout(() => void check(true, true), RECHECK_MS);
    }
  };

  /** What its row is once the core has answered; `busy` where the core goes on with it. */
  const repairOne = async (id: string): Promise<Partial<DoctorRow>> => {
    try {
      const answer = record(await call('repairDoctor', [id]));
      if (answer.ok === true) return { state: answer.pending === true ? 'busy' : 'solved' };
      const { text, args } = words(answer);
      return { state: 'failed', reason: t(text || 'Something went wrong.', args) };
    } catch (reason) {
      return { state: 'failed', reason: errorWording(reason) || t('Something went wrong.') };
    }
  };

  /** One after another; a row asked for while others are repaired waits its turn. */
  const repair = async (ids: readonly string[]) => {
    const rest = state.rows.filter((row) => row.state !== 'busy' && !waiting.includes(row.issue.id));
    const asks = rest.map((row) => row.issue.id).filter((id) => ids.includes(id));
    if (asks.length === 0) return;
    waiting.push(...asks);
    if (state.repairing) {
      for (const id of asks) setRow(id, { state: 'busy', reason: '' });
      return;
    }
    // A check under way would answer for what was there before.
    asked += 1;
    clearTimeout(recheck);
    set({ checking: false, repairing: true, confirmed: false, error: '' });
    for (let id = waiting.shift(); id !== undefined; id = waiting.shift()) {
      setRow(id, { state: 'busy', reason: '' });
      const answer = await repairOne(id);
      setRow(id, answer);
      if (answer.state === 'busy') going.add(id);
      else set({ ended: id });
    }
    set({ repairing: false });
    await check(true);
  };

  /** The user signed in: the checks say whether the row is done. */
  const signedIn = (id: string) => {
    setRow(id, { state: 'busy', reason: '' });
    set({ ended: id });
    // Those that follow the repairs say it too.
    if (!state.repairing) void check(true);
  };

  const attend = () => {
    cards += 1;
    kept.set(sessionId, doctor);
    // Repairs that ended while no card was open: this one shows how.
    if (!state.repairing && going.size === 0) void check(state !== BLANK);
    return () => {
      cards -= 1;
      if (cards > 0 || state.repairing || going.size > 0) return;
      asked += 1;
      clearTimeout(recheck);
      state = BLANK;
      kept.delete(sessionId);
    };
  };

  const doctor: Doctor = {
    attend,
    check: () => check(),
    repair,
    signedIn,
    read: () => state,
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
  return doctor;
}

const doctors = new WeakMap<SurfaceApi, Map<string, Doctor>>();

/** Of a connection and the conversation the checks are about (none: the default route). */
export function doctorOf(api: SurfaceApi, sessionId: string): Doctor {
  const kept = doctors.get(api) ?? new Map<string, Doctor>();
  doctors.set(api, kept);
  const doctor = kept.get(sessionId) ?? createDoctor(api, sessionId, kept);
  kept.set(sessionId, doctor);
  return doctor;
}
