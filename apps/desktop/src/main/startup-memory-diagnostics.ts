import {
  failedStartupProcessMemorySample,
  type StartupProcessMemorySample,
} from './process-memory-diagnostics';

export const STARTUP_PROCESS_MEMORY_EVENT = 'startup-process-memory';

export type StartupMemoryMilestone = 'window-visible-frame' | 'daemon-service-ready';

export type SystemMemoryReading = {
  freeKb: number;
  totalKb: number;
  pressurePercent: number;
};

export type StartupMemoryDiagnosticsDeps = {
  processStartedAt: number;
  isAppReady(): boolean;
  whenAppReady(): Promise<unknown>;
  shouldSkip?(): boolean;
  sampleStartupMemory(): StartupProcessMemorySample;
  readSystemMemory(): SystemMemoryReading;
  readOwnedCorePid(): number | null;
  writeDiagnostic(event: string, details: Record<string, unknown>): void;
  now?(): number;
  schedule?(callback: () => void): () => void;
};

export type StartupMemoryDiagnostics = {
  record(milestone: StartupMemoryMilestone, milestoneAt?: number): boolean;
  dispose(): void;
};

function defaultSchedule(callback: () => void): () => void {
  const handle = setImmediate(callback);
  handle.unref?.();
  return () => clearImmediate(handle);
}

function readSystemMemorySafe(
  readSystemMemory: () => SystemMemoryReading
): SystemMemoryReading | { status: 'failed'; errorName: string } {
  try {
    return readSystemMemory();
  } catch (error) {
    return {
      status: 'failed',
      errorName: error instanceof Error ? error.name : typeof error,
    };
  }
}

export function createStartupMemoryDiagnostics(deps: StartupMemoryDiagnosticsDeps): StartupMemoryDiagnostics {
  const now = deps.now ?? Date.now;
  const shouldSkip = deps.shouldSkip ?? (() => false);
  const schedule = deps.schedule ?? defaultSchedule;

  const recorded = new Set<StartupMemoryMilestone>();
  const pendingCancels = new Set<() => void>();
  let disposed = false;

  const captureAndWrite = (
    milestone: StartupMemoryMilestone,
    milestoneAtMs: number,
    deferredUntilAppReady: boolean,
    readyFailure?: unknown
  ): void => {
    if (disposed || shouldSkip()) return;
    let processSample: StartupProcessMemorySample;
    if (readyFailure !== undefined) {
      processSample = failedStartupProcessMemorySample(readyFailure);
    } else {
      try {
        processSample = deps.sampleStartupMemory();
      } catch (error) {
        processSample = failedStartupProcessMemorySample(error);
      }
    }
    const systemMemory = readSystemMemorySafe(deps.readSystemMemory);
    const sampledAtMs = now();

    deps.writeDiagnostic(STARTUP_PROCESS_MEMORY_EVENT, {
      milestone,
      milestoneOccurredAt: new Date(milestoneAtMs).toISOString(),
      milestoneTotalMs: milestoneAtMs - deps.processStartedAt,
      sampledAt: new Date(sampledAtMs).toISOString(),
      sampledAtUnixMs: sampledAtMs,
      totalMs: sampledAtMs - deps.processStartedAt,
      sampleDelayMs: Math.max(0, sampledAtMs - milestoneAtMs),
      deferredUntilAppReady,
      ...processSample,
      systemMemory,
      nonCoverage: {
        localCore: { covered: false, ownedPid: deps.readOwnedCorePid() },
        otherNonElectronProcesses: { covered: false },
      },
    });
  };

  const scheduleCapture = (
    milestone: StartupMemoryMilestone,
    milestoneAtMs: number,
    deferredUntilAppReady: boolean,
    readyFailure?: unknown
  ): void => {
    let finished = false;
    let cancel: () => void = () => {};
    cancel = schedule(() => {
      finished = true;
      pendingCancels.delete(cancel);
      captureAndWrite(milestone, milestoneAtMs, deferredUntilAppReady, readyFailure);
    });
    if (!finished) pendingCancels.add(cancel);
  };

  return {
    record(milestone, milestoneAt = now()) {
      if (disposed || recorded.has(milestone) || shouldSkip()) return false;
      recorded.add(milestone);

      if (deps.isAppReady()) {
        scheduleCapture(milestone, milestoneAt, false);
        return true;
      }

      void Promise.resolve(deps.whenAppReady()).then(
        () => {
          if (disposed || shouldSkip()) return;
          scheduleCapture(milestone, milestoneAt, true);
        },
        (error: unknown) => {
          if (disposed || shouldSkip()) return;
          scheduleCapture(milestone, milestoneAt, true, error);
        }
      );
      return true;
    },
    dispose() {
      disposed = true;
      for (const cancel of [...pendingCancels]) cancel();
      pendingCancels.clear();
    },
  };
}
