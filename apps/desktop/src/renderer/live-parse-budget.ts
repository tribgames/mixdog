/** What a frame may take of the main thread for live replies' parses; one slower than this hands longer text to the
 *  async queue. */
export const SYNC_MARKDOWN_PARSE_BUDGET_MS = 8;

/** The most text a reply parses in a frame however slowly the page parses: about what one update adds to it, with the
 *  item, row or line that goes on in. */
const PIECE_MAX_UTF16_UNITS = 1024;
/** The page's speed is what its parses of about this much text took, those of a few characters weighing as little. */
const SPEED_UNITS = 4096;
/** What such a text takes until parses tell (markdown-worker-client.ts SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS). */
const SPEED_MS = 5;

/** What the live replies on screen parse on the main thread, together `frameMs` a frame. A reply
 *  whose turn a frame has no time for shows what it showed; in the next one, those that waited longest come first. */
export class LiveParseBudget {
  private spent = 0;
  /** By reply that rendered in this frame: the time its parses took and how much text they read. */
  private replies = new Map<object, { ms: number; units: number }>();
  /** How many replies rendered, or were refused, in the frame before. */
  private sharing = 1;
  private refused = new Map<object, () => void>();
  private frame = 0;
  /** The replies refused in the frame before that had no turn since, by the frame each waits from. */
  private first = new Map<object, number>();
  /** The time each reply's parses took in the last frame it rendered in: about what its next ones take. */
  private readonly took = new WeakMap<object, number>();
  /** The time of the frame `spent` counts for (frameTime). */
  private at: unknown;
  /** The next frame is asked for. */
  private waited = false;
  private ms = SPEED_MS;
  private units = SPEED_UNITS;

  /** `frameTime`: the same all through a frame, another in the next; a frame asked for only to start the budget anew would
   *  draw the window for nothing. `frameMs`: how long the replies' parses may take together in a frame. */
  constructor(
    private readonly nextFrame: (run: () => void) => void,
    private readonly frameTime: () => unknown,
    public frameMs = SYNC_MARKDOWN_PARSE_BUDGET_MS
  ) {}

  /** Whether `reply` may render new text in this frame; if not, `again` runs in the next one. */
  turn(reply: object, again: () => void): boolean {
    this.renew();
    const fits = this.spent === 0 || this.spent + (this.took.get(reply) ?? 0) < this.frameMs;
    const from = this.first.get(reply) ?? this.frame;
    if (fits && [...this.first.values()].every((earlier) => earlier >= from)) {
      this.of(reply);
      return true;
    }
    this.turnNext(reply, again);
    return false;
  }

  /** `reply` could not show all it has in this frame: `again` runs in the next one. */
  turnNext(reply: object, again: () => void): void {
    this.refused.set(reply, again);
    if (this.waited) return;
    this.waited = true;
    this.nextFrame(() => {
      this.waited = false;
      this.renew();
      const refused = this.refused;
      this.refused = new Map();
      for (const run of refused.values()) run();
    });
  }

  /** `reply`'s turn is over. */
  done(reply: object): void {
    this.first.delete(reply);
  }

  leave(reply: object): void {
    this.first.delete(reply);
    this.refused.delete(reply);
    this.replies.delete(reply);
  }

  /** Whether other replies' parses left `reply` less of this frame than it could have. */
  shared(reply: object): boolean {
    return this.spent > this.of(reply).ms;
  }

  /** Whether `reply` may parse `length` characters now. `whole`: it can show them by parsing less. */
  allows(reply: object, length: number, whole: boolean): boolean {
    const own = this.of(reply);
    const cost = (length * this.ms) / this.units;
    const fits = this.spent + cost <= this.frameMs;
    if (whole) return fits && own.ms + cost <= this.frameMs / this.sharing;
    return fits || own.units + length <= PIECE_MAX_UTF16_UNITS;
  }

  /** `reply` parsed `length` characters in `ms`. */
  spend(reply: object, length: number, ms: number): void {
    const own = this.of(reply);
    own.ms += ms;
    own.units += length;
    this.spent += ms;
    const kept = SPEED_UNITS / (SPEED_UNITS + length);
    this.ms = (this.ms + ms) * kept;
    this.units = (this.units + length) * kept;
  }

  private of(reply: object) {
    const own = this.replies.get(reply) ?? { ms: 0, units: 0 };
    this.replies.set(reply, own);
    return own;
  }

  /** The first call of a frame starts its budget. */
  private renew(): void {
    const at = this.frameTime();
    if (at === this.at) return;
    this.at = at;
    this.spent = 0;
    this.sharing = Math.max(1, new Set([...this.replies.keys(), ...this.refused.keys()]).size);
    for (const [reply, { ms }] of this.replies) this.took.set(reply, ms);
    this.replies.clear();
    this.first = new Map([...this.refused.keys()].map((reply) => [reply, this.first.get(reply) ?? this.frame]));
    this.frame += 1;
  }
}

/** A hidden page draws no frames. */
const nextFrame = (run: () => void): void => {
  const drawn = typeof requestAnimationFrame === 'function' && document.visibilityState !== 'hidden';
  if (drawn) requestAnimationFrame(run);
  else setTimeout(run, 0);
};

/** The document's timeline moves once a frame; a hidden page's stands. */
const frameTime = (): unknown =>
  (document.visibilityState !== 'hidden' && document.timeline?.currentTime) || performance.now();

export const pageParseBudget = new LiveParseBudget(nextFrame, frameTime);
