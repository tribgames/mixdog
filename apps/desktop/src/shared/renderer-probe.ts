export const RENDERER_PROBE_FLAG_FILE = 'renderer-profile.on';
/** `renderer-profile.on` stays active while its file mtime is not in the future (beyond `RENDERER_PROBE_FLAG_CLOCK_SKEW_MS`) and is younger than 24 h; recreating or touching it starts a fresh window. */
export const RENDERER_PROBE_FLAG_MAX_AGE_MS = 24 * 60 * 60 * 1000;
/** How far ahead of `Date.now()` a flag's mtime may read and still count as written now: on Windows the file-system
 *  timestamp of a just-written file can lead `Date.now()` by a millisecond. */
export const RENDERER_PROBE_FLAG_CLOCK_SKEW_MS = 1000;
export const RENDERER_PROBE_LOG_FILE = 'renderer-perf.jsonl';

export interface DesktopRendererProbeScript {
  invoker: string;
  invokerType: string;
  sourceURL: string;
  sourceFunctionName: string;
  sourceCharPosition: number;
  duration: number;
  forcedStyleAndLayoutDuration: number;
}

/** One frame over the long-frame threshold. */
export interface DesktopRendererProbeFrame {
  kind: 'frame';
  entryType: 'long-animation-frame' | 'longtask';
  duration: number;
  blockingDuration: number;
  styleAndLayoutDuration: number;
  scripts: DesktopRendererProbeScript[];
}

/** One summary window. `frames` counts distinct animation frames in which
 *  app-scheduled `requestAnimationFrame` callbacks ran during the window (0
 *  when idle; compositor-only frames without app `requestAnimationFrame`
 *  callbacks are not counted, and the probe never requests frames). */
export interface DesktopRendererProbeSummary {
  kind: 'summary';
  windowMs: number;
  frames: number;
  longFrames: number;
  blockedMs: number;
  /** IPC messages received per channel in the window. */
  ipc: Record<string, number>;
}

export type DesktopRendererProbeRecord = DesktopRendererProbeFrame | DesktopRendererProbeSummary;

export interface DesktopRendererProbeApi {
  /** Whether the flag file exists with a non-future mtime (`RENDERER_PROBE_FLAG_CLOCK_SKEW_MS` allowed) younger than `RENDERER_PROBE_FLAG_MAX_AGE_MS` (24 h). */
  enabled(): Promise<boolean>;
  /** Counts the IPC messages each channel receives (on), or stops and forgets. */
  countIpc(on: boolean): void;
  /** The per-channel counts since the previous take. */
  takeIpcCounts(): Record<string, number>;
  /** Appends one record to the probe log while the flag exists. */
  write(record: DesktopRendererProbeRecord): void;
}
