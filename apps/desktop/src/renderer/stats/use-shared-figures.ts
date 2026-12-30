import { useCallback, useEffect, useRef, useState } from 'react';

import { record } from '../record-utils';
import { DAY, mayStillCome, readStatsFigures, type StatsFigures, type StatsSpan } from './stats-figures';
import type { StatsApi } from './stats-routes';

/** What the core answered for a period or a day: figures, none yet (`few`), or none because the server is out of reach. */
export type SharedFigures = StatsFigures | 'few' | 'offline';

interface Answer {
  figures: SharedFigures;
  /** The figures as they came: the same text is the same figures. */
  text?: string;
  /** The server is out of reach, and the figures are those it had then. */
  since?: number;
  /** After joining: the first `report` is not taken yet, or it is and the `file` with it is about to come. */
  awaits?: unknown;
  /** When it was asked for. */
  at?: number;
}
const OFFLINE: Answer = { figures: 'offline' };
const AGAIN_MS = 3_000;
/** What is in sight is asked for anew no more often: as often as the app looks for an update. An answer that nothing changed
 *  has no file in it. */
const NEWER_MS = 5 * 60_000;
/** When what was asked for `at` is asked for anew: at the end of the day (UTC) at the latest, as the last days are others
 *  from then on. */
const dueAt = (at: number) => Math.min(at + NEWER_MS, (Math.floor(at / DAY) + 1) * DAY);
/** A day that is over is asked for once, as soon as the server is there, unless its file may still come. */
const isSettled = (span: StatsSpan, answer: Answer | undefined) =>
  typeof span === 'string' &&
  answer !== undefined &&
  answer.figures !== 'offline' &&
  answer.since === undefined &&
  !(answer.figures === 'few' && mayStillCome(span, answer.at));

const isHidden = () => document.visibilityState === 'hidden';

async function readFigures(api: StatsApi | undefined, span: StatsSpan, held?: true): Promise<Answer> {
  const query = { ...(typeof span === 'string' ? { day: span } : { period: span }), ...(held && { held }) };
  const at = Date.now();
  const [answer] = (await api?.readCapabilities?.([{ capability: 'getSharedStats', args: [query] }])) ?? [];
  if (!answer?.ok) return OFFLINE;
  const { figures, checkedAt, unreachable, sharing } = record(answer.value);
  const { awaits } = record(sharing);
  const read = readStatsFigures(figures, span);
  if (!read) return { figures: unreachable === true ? 'offline' : 'few', awaits, at };
  const since = unreachable === true && typeof checkedAt === 'number' ? checkedAt : undefined;
  return { figures: read, text: JSON.stringify(figures), since, awaits, at };
}

/** The figures of the periods and days a page is of (`spans`) and of those it can do without (`extra`), and newer ones while they are in sight and the window is not hidden; after
 *  joining until the person's own are in. What the core holds of them stands until they are answered. undefined: not
 *  answered yet. */
export function useSharedFigures(api: StatsApi | undefined, spans: readonly StatsSpan[], extra: readonly StatsSpan[]) {
  const wanted = [...new Set([...extra, ...spans])];
  const [read, setRead] = useState<Partial<Record<StatsSpan, Answer>>>({});
  /** Those the core holds nothing of: they are there when the server has answered. */
  const [awaited, setAwaited] = useState<ReadonlySet<StatsSpan>>(() => new Set());
  /** When each was asked for last. */
  const asked = useRef(new Map<StatsSpan, number>());
  const following = useRef(new Set<StatsSpan>());
  const shown = useRef(new Map<StatsSpan, Answer | undefined>());
  const inSight = useRef(wanted);
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  const show = useCallback((span: StatsSpan, answer?: Answer) => {
    shown.current.set(span, answer);
    if (live.current) setRead((now) => ({ ...now, [span]: answer }));
  }, []);
  /** What there is stays where the answer has no figures, and is not drawn again where it has the same. That the server was
   *  out of reach is no answer: any other takes its place. Whether there are newer figures. */
  const put = useCallback(
    (span: StatsSpan, answer: Answer) => {
      const now = shown.current.get(span);
      const isNew = Boolean(answer.text) && answer.text !== now?.text;
      if (isNew || (now?.figures === 'offline' && answer.figures !== 'offline')) show(span, answer);
      else if (now?.text && answer.text && answer.since !== now.since) show(span, { ...now, since: answer.since });
      // Nothing to draw, but it was seen later.
      else if (now?.figures === 'few' && answer.figures === 'few') shown.current.set(span, answer);
      return isNew;
    },
    [show]
  );
  const follow = useCallback(
    async (span: StatsSpan, awaited: unknown) => {
      if (!awaited || typeof span === 'string' || following.current.has(span)) return;
      following.current.add(span);
      let renewed = false;
      for (let awaits: unknown = awaited; awaits; ) {
        await new Promise((resolve) => setTimeout(resolve, AGAIN_MS));
        if (!live.current) break;
        if (isHidden() || !inSight.current.includes(span)) {
          // Asked for as soon as it is in sight again.
          asked.current.set(span, 0);
          break;
        }
        // Until the report is taken, the server has nothing new to say.
        const answer = await readFigures(api, span, awaits === 'report' ? true : undefined).catch(() => OFFLINE);
        const changed = put(span, answer);
        // The days before joining may come in two files: it ends with one that stays the same.
        if (awaits === 'file' && renewed && !changed) break;
        renewed ||= changed && awaits === 'file';
        awaits = answer.awaits;
      }
      following.current.delete(span);
    },
    [api, put]
  );
  const ask = useCallback(
    async (span: StatsSpan) => {
      asked.current.set(span, Date.now());
      const wait = (is: boolean) => {
        if (live.current) setAwaited((now) => new Set([...now].filter((one) => one !== span).concat(is ? span : [])));
      };
      const newest = readFigures(api, span).catch(() => OFFLINE);
      const held = readFigures(api, span, true).catch(() => OFFLINE);
      const first = await Promise.race([newest, held]);
      show(span, first.text ? first : undefined);
      wait(!first.text);
      const last = await newest;
      if (first.text) put(span, last);
      else show(span, last);
      wait(false);
      void follow(span, last.awaits);
    },
    [api, show, put, follow]
  );
  const renew = useCallback(
    async (span: StatsSpan) => {
      asked.current.set(span, Date.now());
      const answer = await readFigures(api, span).catch(() => OFFLINE);
      put(span, answer);
      void follow(span, answer.awaits);
    },
    [api, put, follow]
  );
  /** It had no figures when it was in sight before, and may have some now. */
  const isBare = (span: StatsSpan) => {
    const answer = shown.current.get(span);
    return answer !== undefined && !answer.text && !isSettled(span, answer);
  };
  useEffect(() => {
    const before = inSight.current;
    inSight.current = wanted;
    for (const span of wanted) if (!asked.current.has(span) || (!before.includes(span) && isBare(span))) void ask(span);
  });
  const names = wanted.join();
  // biome-ignore lint/correctness/useExhaustiveDependencies: what comes into sight may have been asked for long ago
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const look = () => {
      clearTimeout(timer);
      if (isHidden()) return;
      const open = inSight.current.filter((span) => !isSettled(span, shown.current.get(span)));
      if (!open.length) return;
      const dueIn = (span: StatsSpan) => dueAt(asked.current.get(span) ?? 0) - Date.now();
      for (const span of open) if (dueIn(span) <= 0) void renew(span);
      timer = setTimeout(look, Math.min(...open.map(dueIn)));
    };
    look();
    document.addEventListener('visibilitychange', look);
    return () => {
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', look);
    };
  }, [names, renew]);
  const old = wanted.flatMap((span) => read[span]?.since ?? []);
  return {
    of: (span: StatsSpan) => read[span]?.figures,
    isAwaited: (span: StatsSpan) => awaited.has(span),
    /** Since when the server is out of reach: the time of the oldest figures in sight. */
    since: old.length ? Math.min(...old) : null,
    again: () => {
      for (const span of wanted) if (!isSettled(span, shown.current.get(span))) void ask(span);
    },
  };
}
