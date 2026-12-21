interface PowerSaveBlockerLike {
  start(type: 'prevent-app-suspension' | 'prevent-display-sleep'): number;
  stop(id: number): void;
  isStarted(id: number): boolean;
}

/** Holds the PC awake while work runs on its core (core-work.ts) and the setting allows it. */
export class AgentAwakeService {
  private enabled = true;
  private until = 0;
  private limitTimer: NodeJS.Timeout | undefined;
  private blockerId: number | null = null;

  constructor(private readonly blocker: PowerSaveBlockerLike) {}

  setEnabled(enabled: boolean): void {
    this.enabled = enabled;
    this.reevaluate();
  }

  /** Holds until `until` (epoch ms): `Infinity` for work without a limit, 0 for none. The newest call decides alone. */
  holdUntil(until: number): void {
    this.until = until;
    this.reevaluate();
  }

  /** Re-check without new input (the limit reached, system resume). */
  reevaluate(): void {
    clearTimeout(this.limitTimer);
    const left = this.until - Date.now();
    if (!this.enabled || left <= 0) {
      this.stopBlocker();
      return;
    }
    this.startBlocker();
    if (left === Infinity) return;
    this.limitTimer = setTimeout(() => this.reevaluate(), left);
    this.limitTimer.unref?.();
  }

  dispose(): void {
    this.holdUntil(0);
  }

  private startBlocker(): void {
    try {
      if (this.blockerId !== null && this.blocker.isStarted(this.blockerId)) return;
      this.blockerId = this.blocker.start('prevent-app-suspension');
    } catch {
      // Keep-awake is best-effort; never let a platform failure break a turn.
      this.blockerId = null;
    }
  }

  private stopBlocker(): void {
    if (this.blockerId === null) return;
    const id = this.blockerId;
    this.blockerId = null;
    try {
      this.blocker.stop(id);
    } catch {
      /* already released */
    }
  }
}
