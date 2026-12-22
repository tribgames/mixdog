import { MAX_VERSION_TURNS, type VisualizeVersionTurn } from '../../shared/visualize';
import type { VisualizeServiceContext } from './context';
import type { TabState, UndrawnPicture } from './tab-state';

/** A failure that can pass is not tried again sooner: twice the longest render (`RENDER_TIMEOUT_MS`), so cards asking
 *  again never keep the one render slot busy. */
const UNDRAWN_RETRY_MS = 60_000;

/** A tab in memory or as it was parked. */
interface PicturedTab {
  revision: number;
  shown?: { n: number } | null;
  compare?: boolean;
  liveUnkept?: boolean;
  historyFull?: boolean;
  versions?: ReadonlyArray<{ n: number }>;
  undrawn?: UndrawnPicture[];
}

/** The version the tab draws now: a kept one it shows, else its newest (0
 *  without versions or when live files were not kept as a version). */
export function shownVersionOf(tab: PicturedTab): number {
  if (tab.shown) return tab.shown.n;
  if (tab.liveUnkept || tab.historyFull) return 0;
  return tab.versions?.at(-1)?.n ?? 0;
}

/** Whether version `n` could not be drawn, and is not to be tried again yet; `offline`: or was drawn without its network. */
export function isUndrawn(tab: PicturedTab, n: number, { offline = true } = {}): boolean {
  const shown = !tab.compare && shownVersionOf(tab) === n;
  return (tab.undrawn ?? []).some(
    (one) =>
      (shown ? one.revision === tab.revision : n > 0 && one.version === n) &&
      (offline || !one.offline) &&
      (one.retryAt === undefined || Date.now() < one.retryAt)
  );
}

/** Remember what got no picture; unless `lasting`, another try is worth it later. */
export function rememberUndrawn(
  tab: TabState,
  { revision, version, offline }: Omit<UndrawnPicture, 'retryAt'>,
  lasting: boolean
): void {
  const others = (tab.undrawn ?? []).filter(
    (one) => one.version && one.version !== version && tab.versions?.some((kept) => kept.n === one.version)
  );
  tab.undrawn = [
    ...others,
    {
      ...(revision === undefined ? {} : { revision }),
      ...(version ? { version } : {}),
      ...(offline ? { offline } : {}),
      ...(lasting ? {} : { retryAt: Date.now() + UNDRAWN_RETRY_MS }),
    },
  ];
}

/** Keep `thumbnail` with the tab's version `n`, whichever version the tab shows. */
export function storeVersionThumbnail(
  ctx: Pick<VisualizeServiceContext, 'versions'>,
  sessionId: string,
  tab: TabState,
  n: number,
  thumbnail: string
): void {
  if (!n) return;
  const entry = tab.inlineHistory?.find((candidate) => candidate.n === n);
  if (entry) entry.thumbnail = thumbnail;
  else if (!tab.inline) ctx.versions?.keepThumbnail(sessionId, tab.id, n, thumbnail);
}

/** Record `thumbnail` as the tab's card picture of version `n`; an `offline` one is shown, not kept with the version. */
export function keepVersionThumbnail(
  ctx: Pick<VisualizeServiceContext, 'versions'>,
  sessionId: string,
  tab: TabState,
  n: number,
  thumbnail: string,
  offline = false
): void {
  tab.thumbnail = thumbnail;
  tab.thumbnailVersion = n;
  tab.thumbnailOffline = offline;
  if (!offline) storeVersionThumbnail(ctx, sessionId, tab, n, thumbnail);
}

/** Record that `turn` ended on the tab's newest version, kept with the version
 *  (the version store; an inline tab's history entry) and in the tab's list,
 *  which the state carries to the cards of every window and device. */
export function keepVersionTurn(
  ctx: Pick<VisualizeServiceContext, 'versions'>,
  sessionId: string,
  tab: TabState,
  turn: VisualizeVersionTurn
): void {
  if (tab.liveUnkept || tab.historyFull) return;
  const n = tab.versions?.at(-1)?.n ?? 0;
  const listed = tab.versions?.find((candidate) => candidate.n === n);
  if (!n || !listed) return;
  const entry = tab.inlineHistory?.find((candidate) => candidate.n === n);
  if (entry)
    entry.turns = [...(entry.turns ?? []).filter((one) => one.since !== turn.since), turn].slice(-MAX_VERSION_TURNS);
  else if (tab.inline || !ctx.versions?.keepTurn(sessionId, tab.id, n, turn)) return;
  listed.turns = [...(listed.turns ?? []).filter((one) => one.since !== turn.since), turn].slice(-MAX_VERSION_TURNS);
}

/** The kept card picture of the tab's version `n`; '' when none was taken. */
export async function versionThumbnail(
  ctx: Pick<VisualizeServiceContext, 'versions'>,
  sessionId: string,
  tab: TabState,
  n: number
): Promise<string> {
  if (tab.thumbnail && tab.thumbnailVersion === n && !tab.thumbnailOffline) return tab.thumbnail;
  if (!n) return '';
  if (tab.inline) return tab.inlineHistory?.find((candidate) => candidate.n === n)?.thumbnail ?? '';
  return (await ctx.versions?.readThumbnail(sessionId, tab.id, n)) ?? '';
}
