import type { SessionAttention } from '../shared/session-attention';

/** The sidebar groups a session joins for its status, ahead of 최근 and the
 *  project folders: 확인 필요 (it waits on the user's approval or answer, it
 *  failed, or it holds a turn the user has not seen) and 작업 중 (a turn is in
 *  flight, or its agent waits on background work it handed off). */
export type SidebarStatusGroup = 'needs' | 'working';
/** The groups that take a session out of the list it would rest in (최근 or
 *  its project folder): 즐겨찾기 its favourites first, then the status groups. */
export const PLACING_GROUPS = ['favorites', 'needs', 'working'] as const;
export type SidebarPlacingGroup = (typeof PLACING_GROUPS)[number];

export function sidebarStatusGroup(attention: SessionAttention | ''): SidebarStatusGroup | '' {
  switch (attention) {
    case 'needs-you':
    case 'asking':
    case 'failed':
    case 'unread':
      return 'needs';
    case 'running':
    case 'waiting':
      return 'working';
    default:
      return '';
  }
}

export interface SidebarStatusPlacement {
  favorites: readonly string[];
  needs: readonly string[];
  working: readonly string[];
  /** Every session one of these groups shows. */
  placed: ReadonlySet<string>;
}

const sameIds = (left: readonly string[], right: readonly string[]) =>
  left.length === right.length && left.every((id, index) => id === right[index]);

function placedGroup(placement: SidebarStatusPlacement, sessionId: string): SidebarPlacingGroup | '' {
  return PLACING_GROUPS.find((group) => placement[group].includes(sessionId)) ?? '';
}

/** How long 작업 중 keeps a session whose work stopped and that has nothing
 *  else to show, before it goes back to rest: a short gap between tool calls
 *  or between an agent's end and its Lead's continuation (the core's own
 *  notifier waits 2.5 s for that hand-off before calling a turn done) never
 *  bounces it out and back in. Its mark changes at once. */
export const WORKING_LEAVE_GRACE_MS = 2_500;

/** The sessions 작업 중 still shows past their work, each until its deadline;
 *  `placeStatusSessions` keeps `until` up to date for the time `now`. */
export interface WorkingGrace {
  now: number;
  until: Map<string, number>;
}

/** Which of `rows` (the unarchived sessions, newest first) a placing group
 *  shows, whatever their project: a favourite stays in 즐겨찾기 with its own
 *  mark, any other session with a status joins its status group. A hidden
 *  group takes none, so its sessions stay where they rest. A `held` session
 *  (one being renamed) keeps the group it had in `previous`. An `open` one (the
 *  conversation in view) joins no status group nor changes one, so nothing in
 *  the list moves for what happens in that conversation; it still comes to rest
 *  once its status ends, and 즐겨찾기 still takes or lets it go. With `grace`,
 *  a session leaving 작업 중 for rest stays there for WORKING_LEAVE_GRACE_MS;
 *  one that needs the user moves at once. `previous` comes back while nothing
 *  moved. */
export function placeStatusSessions(
  rows: readonly { id: string; favorite?: boolean }[],
  attentionOf: (sessionId: string) => SessionAttention | '',
  shown: ReadonlySet<SidebarPlacingGroup>,
  previous?: SidebarStatusPlacement,
  held?: ReadonlySet<string>,
  open?: ReadonlySet<string>,
  grace?: WorkingGrace
): SidebarStatusPlacement {
  const placed: Record<SidebarPlacingGroup, string[]> = { favorites: [], needs: [], working: [] };
  const graced = new Set<string>();
  for (const row of rows) {
    const favorite = row.favorite && shown.has('favorites');
    const prior = previous ? placedGroup(previous, row.id) : undefined;
    const live = favorite ? 'favorites' : sidebarStatusGroup(attentionOf(row.id));
    let kept: SidebarPlacingGroup | '' | undefined;
    if (held?.has(row.id)) kept = prior;
    else if (open?.has(row.id) && live && !favorite && prior !== 'favorites') kept = prior;
    else if (grace && prior === 'working' && live === '') {
      const until = grace.until.get(row.id) ?? grace.now + WORKING_LEAVE_GRACE_MS;
      if (until > grace.now) {
        kept = 'working';
        graced.add(row.id);
        grace.until.set(row.id, until);
      }
    }
    const group = kept !== undefined && (kept === '' || shown.has(kept)) ? kept : live;
    if (group && shown.has(group)) placed[group].push(row.id);
  }
  if (grace) for (const id of grace.until.keys()) if (!graced.has(id)) grace.until.delete(id);
  if (previous && PLACING_GROUPS.every((group) => sameIds(previous[group], placed[group]))) return previous;
  return { ...placed, placed: new Set(PLACING_GROUPS.flatMap((group) => placed[group])) };
}

/** The rows of a list that rest there: none a placing group shows, none
 *  listed `elsewhere` (최근 leaves project sessions to their folders). */
export function restingRows<T extends { id: string }>(
  rows: readonly T[],
  placement: SidebarStatusPlacement,
  elsewhere?: ReadonlyMap<string, unknown>
): T[] {
  return rows.filter((row) => !placement.placed.has(row.id) && !elsewhere?.has(row.id));
}
