// Each finished start of the phone page and each return from the background, as one line in the PC's log
// (`remote/connectionTimeline`: the core keeps 1500 characters of `[A-Za-z0-9_=@:. -]`). Sent only once the screen is usable.
// `name@ms` counts from the wait's start (a cold start's: navigation), negative before it. Values are fixed tokens, versions and
// numbers: never a name, address, id, token or text.
import type { NativeLaunchTimes } from '../shared/native-app';
import type { ConnectionTimeline, ConnectionTimelineRecord } from './remote-connection-timeline';

export interface ConnectionReportEnv {
  readonly platform: string;
  /** The installed phone app's version; '' in a browser. */
  readonly appVersion: string;
  readonly pageVersion: string;
  /** Asked once, for the page's first start. */
  launchTimes(): Promise<NativeLaunchTimes | null>;
  /** Whether a line sent now can reach the PC. */
  live(): boolean;
  send(text: string): void;
}

type PageSource = 'cache' | 'network' | 'unknown';

/** Whether the service worker opened this page from the device (sw-shell.js marks what it answers from there). */
export function pageSource(): PageSource {
  const [navigation] = performance.getEntriesByType('navigation') as PerformanceNavigationTiming[];
  if (!navigation?.serverTiming) return 'unknown';
  return navigation.serverTiming.some(({ name }) => name === 'mixdog-stored') ? 'cache' : 'network';
}

const token = (value: string): string => value.replace(/[^\w.:-]+/gu, '-').slice(0, 40) || 'unknown';

function reportText(
  record: ConnectionTimelineRecord,
  env: ConnectionReportEnv,
  source: PageSource,
  paintedWallMs: number | undefined,
  launch: NativeLaunchTimes | null
): string {
  const [first] = record.phases;
  const originWallMs = record.startedWallMs - (first?.phase === 'page-load' ? first.atMs : 0);
  const since = (name: string, wallMs: number | undefined): string[] =>
    typeof wallMs === 'number' && wallMs > 0 ? [`${name}@${Math.round(wallMs - originWallMs)}`] : [];
  const start = record.path !== 'return';
  return [
    `start=${record.path}`,
    `platform=${token(env.platform)}`,
    ...(env.appVersion ? [`app=${token(env.appVersion)}`] : []),
    `page=${token(env.pageVersion)}`,
    ...(start ? [`from=${source}`] : []),
    `total=${record.totalMs}`,
    ...(record.endedReason ? [`end=${token(record.endedReason)}`] : []),
    ...(record.retries > 0 ? [`retries=${record.retries}`, `retry=${token(record.retryReason ?? '')}`] : []),
    ...since('process', launch?.processStartedAt),
    ...since('picker-left', launch?.pickerLeftAt),
    ...record.phases.map(({ phase, atMs }) => `${phase}@${atMs}`),
    ...(start && paintedWallMs !== undefined && paintedWallMs >= originWallMs ? since('painted', paintedWallMs) : []),
  ].join(' ');
}

/** A return the relay's pong ended (`no check due`) left a usable screen; every other end is a wait that never finished. */
const finished = ({ path, endedReason }: ConnectionTimelineRecord): boolean =>
  path !== 'redial' && (endedReason === undefined || endedReason === 'no check due');

export function reportConnectionTimings(
  timeline: Pick<ConnectionTimeline, 'records' | 'firstPaint' | 'subscribe'>,
  env: ConnectionReportEnv
): () => void {
  let lastId = 0;
  let launchAsked = false;
  let launch: NativeLaunchTimes | null = null;
  const waiting: ConnectionTimelineRecord[] = [];
  const flush = async (): Promise<void> => {
    while (waiting.length > 0 && env.live()) {
      const [record] = waiting;
      const paint = timeline.firstPaint();
      // A start's line waits for its conversation, unless a later wait finished without it.
      if (record.path !== 'return' && paint.awaited && waiting.length === 1) return;
      if (record.path !== 'return' && !launchAsked) {
        launchAsked = true;
        launch = await env.launchTimes().catch(() => null);
        continue;
      }
      waiting.shift();
      env.send(reportText(record, env, pageSource(), paint.wallMs, record.path === 'return' ? null : launch));
      if (record.path !== 'return') launch = null;
    }
  };
  let flushing = Promise.resolve();
  return timeline.subscribe(() => {
    const added = timeline.records().filter(({ id }) => id > lastId);
    lastId = added[0]?.id ?? lastId;
    waiting.push(...added.filter(finished).reverse());
    flushing = flushing.then(flush).catch(() => undefined);
  });
}
