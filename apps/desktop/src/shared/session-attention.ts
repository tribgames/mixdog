/** The one status a session surface (a tab, a sidebar row, a collapsed
 *  project group) shows. Strongest first: a session blocked on the user
 *  outranks a failure, a failure outranks waiting on background work, waiting
 *  outranks live work (a turn parked in `task wait` is in flight but not
 *  working), and live work outranks an unseen finished turn. */
export type SessionAttention = 'needs-you' | 'asking' | 'failed' | 'waiting' | 'running' | 'unread';

/** 'asking' is a needs-you wait on the user's ANSWER (ask_user) rather than an
 *  approval: same rank, its own glyph. */
const SESSION_ATTENTION_ORDER: readonly SessionAttention[] = [
  'needs-you',
  'asking',
  'failed',
  'waiting',
  'running',
  'unread',
];

interface SessionAttentionSignals {
  /** A turn of the session (or of an agent it owns) waits on the user's approval. */
  needsUser?: boolean;
  /** With `needsUser`: the wait is for an ask_user answer, not an approval. */
  asking?: boolean;
  /** The session or an agent it owns ended in a failure not yet cleared. */
  failed?: boolean;
  /** The session waits on background work it, or an agent under it, handed off. */
  waiting?: boolean;
  /** A turn of the session or of its agents is in flight. */
  running?: boolean;
  /** A finished turn the user has not seen. */
  unread?: boolean;
}

export function sessionAttention({
  needsUser,
  asking,
  failed,
  waiting,
  running,
  unread,
}: SessionAttentionSignals): SessionAttention | '' {
  if (needsUser) return asking ? 'asking' : 'needs-you';
  if (failed) return 'failed';
  if (waiting) return 'waiting';
  if (running) return 'running';
  if (unread) return 'unread';
  return '';
}

/** THE rule for a group/category header (sidebar sections, project folders,
 *  automation groups): it shows a status only when it adds information its
 *  rows do not, i.e. while COLLAPSED (an open group's rows speak for
 *  themselves). The status is derived live from the children's current
 *  statuses, never latched: strongest of needs-you/asking > failed > waiting >
 *  running, and an unseen finished turn (the unread dot) only when nothing
 *  stronger is going on. A group whose children are all idle or finished
 *  shows nothing: finished is the absence of a status, never a "Completed"
 *  label. */
export function groupSessionAttention(
  collapsed: boolean,
  sessionIds: Iterable<string>,
  attentionOf: (sessionId: string) => SessionAttention | ''
): SessionAttention | '' {
  if (!collapsed) return '';
  const statuses: Array<SessionAttention | ''> = [];
  for (const id of sessionIds) statuses.push(attentionOf(id));
  return strongestSessionAttention(statuses);
}

/** The strongest status of a group of sessions ('' when none has one). */
export function strongestSessionAttention(values: Iterable<SessionAttention | ''>): SessionAttention | '' {
  let best = SESSION_ATTENTION_ORDER.length;
  for (const value of values) {
    const rank = value ? SESSION_ATTENTION_ORDER.indexOf(value) : -1;
    if (rank >= 0 && rank < best) best = rank;
  }
  return SESSION_ATTENTION_ORDER[best] ?? '';
}
