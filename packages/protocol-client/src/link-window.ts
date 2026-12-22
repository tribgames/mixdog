/** What a connection's bulk keeps on its way in one direction: as much as the link delivers in a round trip, which keeps it full, and
 *  this long (a second round trip where that is longer, so the window at least doubles until the link is full). A message sent after
 *  it waits behind those bytes (the relay and a radio queue hold them in order), so this bounds how long bulk holds up live text or an
 *  approval. */
const HOLD_MS = 250;
/** What was learned of a link this long before the last answer says nothing of what it delivers now. */
const STALE_MS = 500;
/** The smallest page: a multiple of three, so whole pages also join as base64. */
const LEAST_PAGE = 48 * 1024;
/** Pages on their way at once: with fewer the link idles for a round trip. */
const LEAST_PAGES = 3;
const PAGES = 4;
const FIRST_SIZE = PAGES * LEAST_PAGE;
/** What a unit counts at least, however far deflate shrank the last page: a read whose bytes stop shrinking then holds up a later
 *  message for twice the hold at most. */
const LEAST_WEIGHT = 0.5;

export interface PageOptions<T> {
  /** Whether an answer is the end: no page is asked for after it. */
  last?(answer: T, length: number): boolean;
  /** The most bytes one unit of the read takes on the wire: 1 for bytes, more for characters. */
  unit?: number;
  /** What a unit is taken to weigh on the wire until the first answer says it (`weightOf` an earlier answer of the same content). */
  weight?: number;
  /** Every page is as long as `limit`, whatever the link. */
  whole?: boolean;
  /** Aborted, the read asks for no further page and rejects once the pages out have settled. */
  signal?: AbortSignal;
}

/** One read or upload: what its units weigh on the wire, by its last answer. */
interface Load {
  readonly unit: number;
  readonly whole: boolean;
  weight: number;
}

interface Turn {
  readonly length: number;
  /** What it counts of the window, and the most it can take of `most`. */
  readonly cost: number;
  readonly heaviest: number;
  readonly sentAt: number;
  readonly delivered: number;
  readonly link: number;
}

interface Waiting {
  readonly load: Load;
  readonly limit: number;
  go(turn: Turn): void;
}

/** Paces the bulk of one connection in one direction (byte-range reads, or upload chunks) to its link. Every answer says how fast the
 *  link is: the bytes that crossed since its page was asked for, over the time that took. The window is what that rate delivers in a
 *  round trip and `HOLD_MS`, and a page is a share of it. Until `carriedBy` names a link there is none to fit (a port of this
 *  computer): pages are as long as they may be, as many at once as `most` holds. */
export class LinkWindow {
  /** Bytes on their way at most, however fast the link. Zero: one page at a time. */
  most: number;
  private readonly now: () => number;
  private readonly cost: (answer: unknown) => number | undefined;
  private path: (() => unknown) | undefined;
  private carrier: unknown;
  /** How many links there were: a page asked for on an earlier one says nothing of this one. */
  private links = 0;
  private size = FIRST_SIZE;
  /** The quickest answer on this link: its round trip and one page. */
  private quickest = Number.POSITIVE_INFINITY;
  private out = 0;
  private heaviest = 0;
  /** Pages out, and those of them asked for on an earlier link. */
  private open = 0;
  private older = 0;
  private delivered = 0;
  private answeredAt = 0;
  private readonly waiting: Waiting[] = [];

  /** `cost`: the bytes the page of an answer took on the wire; the page's length where it does not say. */
  constructor(
    most: number,
    now: () => number = () => performance.now(),
    cost: (answer: unknown) => number | undefined = () => undefined
  ) {
    this.most = most;
    this.now = now;
    this.cost = cost;
  }

  /** A new connection carries the pages from here on. `path` names what carries it at the moment (another relay leg, a direct path):
   *  each change of it is another link too. */
  carriedBy(path: () => unknown): void {
    this.path = path;
    this.carrier = path();
    this.startAnew();
  }

  /** Moves `[start, end)` in pages of at most `limit` units, asked for in order and as many at once as the window holds, and answers
   *  their answers in order. The first failure rejects once the pages out have settled, and no page is asked for after it. */
  async pages<T>(
    start: number,
    end: number,
    limit: number,
    move: (offset: number, length: number) => Promise<T>,
    { last, unit = 1, weight = 1, whole = false, signal }: PageOptions<T> = {}
  ): Promise<T[]> {
    const load: Load = { unit, whole, weight };
    const answers: T[] = [];
    const open: Promise<void>[] = [];
    const failures: unknown[] = [];
    let over = false;
    let offset = start;
    do {
      const turn = await this.turn(load, Math.min(limit, end - offset), signal);
      if (!turn) break;
      if (over) {
        this.leave(turn);
        break;
      }
      const index = open.length;
      open.push(
        move(offset, turn.length).then(
          (answer) => {
            answers[index] = answer;
            if (last?.(answer, turn.length)) over = true;
            load.weight = this.weightOf(answer, turn.length);
            this.learn(turn, this.cost(answer) ?? turn.length, whole);
            this.leave(turn);
          },
          (error: unknown) => {
            failures.push(error);
            over = true;
            this.leave(turn);
          }
        )
      );
      offset += turn.length;
    } while (offset < end);
    await Promise.all(open);
    if (failures.length) throw failures[0];
    signal?.throwIfAborted();
    return answers;
  }

  /** What a unit of content weighs on the wire by an answer that carried `length` of them. */
  weightOf(answer: unknown, length: number): number {
    return Math.max(LEAST_WEIGHT, (this.cost(answer) ?? length) / Math.max(1, length));
  }

  /** Waits, in the order asked, until the next page of at most `limit` units fits; null once `signal` aborts. */
  private turn(load: Load, limit: number, signal: AbortSignal | undefined): Promise<Turn | null> {
    if (signal?.aborted) return Promise.resolve(null);
    this.look();
    if (!this.waiting.length && this.fits(load, limit)) return Promise.resolve(this.enter(load, limit));
    return new Promise((resolve) => {
      const withdraw = (): void => {
        this.waiting.splice(this.waiting.indexOf(waiting), 1);
        resolve(null);
        this.admit();
      };
      const waiting: Waiting = {
        load,
        limit,
        go: (turn) => {
          signal?.removeEventListener('abort', withdraw);
          resolve(turn);
        },
      };
      signal?.addEventListener('abort', withdraw, { once: true });
      this.waiting.push(waiting);
    });
  }

  private startAnew(): void {
    this.links += 1;
    this.older = this.open;
    this.size = FIRST_SIZE;
    this.quickest = Number.POSITIVE_INFINITY;
  }

  /** The link the window was fitted to is gone, or was last seen too long ago to say what it delivers now. */
  private look(): void {
    if (!this.path) return;
    const carrier = this.path();
    if (carrier === this.carrier && (this.open > 0 || this.now() - this.answeredAt <= STALE_MS)) return;
    this.carrier = carrier;
    this.startAnew();
  }

  private page({ unit, whole, weight }: Load, limit: number): number {
    if (!this.path || whole) return limit;
    const share = Math.min(this.size / weight, this.most / unit) / PAGES;
    return share >= limit ? limit : Math.min(limit, Math.max(LEAST_PAGE, Math.floor(share / 3) * 3));
  }

  private fits(load: Load, limit: number): boolean {
    if (this.open === 0) return true;
    // The new link carries what was out first, and its round trip shows once that is through.
    if (this.older > 0) return false;
    const length = this.page(load, limit);
    if (this.heaviest + length * load.unit > this.most) return false;
    return !this.path || this.out + length * load.weight <= this.size;
  }

  private enter(load: Load, limit: number): Turn {
    const length = this.page(load, limit);
    const turn: Turn = {
      length,
      cost: length * load.weight,
      heaviest: length * load.unit,
      sentAt: this.now(),
      delivered: this.delivered,
      link: this.links,
    };
    this.out += turn.cost;
    this.heaviest += turn.heaviest;
    this.open += 1;
    return turn;
  }

  private leave({ cost, heaviest, link }: Turn): void {
    this.out -= cost;
    this.heaviest -= heaviest;
    this.open -= 1;
    if (link !== this.links) this.older -= 1;
    this.look();
    this.admit();
  }

  private admit(): void {
    for (let next = this.waiting[0]; next && this.fits(next.load, next.limit); next = this.waiting[0]) {
      this.waiting.shift();
      next.go(this.enter(next.load, next.limit));
    }
  }

  /** The window is full once a page takes a round trip and the hold to answer. One answered sooner says how fast the link is at least,
   *  never that it is slower: the link may have idled meanwhile. A page not sized for the link does not say its round trip. */
  private learn({ sentAt, delivered, link }: Turn, bytes: number, whole: boolean): void {
    this.delivered += bytes;
    this.answeredAt = this.now();
    if (link !== this.links || whole) return;
    const took = Math.max(1, this.answeredAt - sentAt);
    this.quickest = Math.min(this.quickest, took);
    const full = this.quickest + Math.max(HOLD_MS, this.quickest);
    const fitted = ((this.delivered - delivered) * full) / took;
    if (took > full || fitted > this.size) this.size = Math.max(LEAST_PAGES * LEAST_PAGE, fitted);
  }
}
