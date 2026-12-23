/** Sizes are summed in whole numbers of this fraction of a pixel: such sums are exact in any order, so a size changed over
 *  and over leaves the ones under it where they would be had it been so from the start. Far finer than the device pixel a
 *  row ends on, over any number of rows a list holds. */
const UNITS_PER_PX = 2 ** 20;
const unitsOf = (px: number): number => Math.round(px * UNITS_PER_PX);

/** Row sizes in order, and how far down each row begins (a binary indexed tree): a size changed, or a row that joins or
 *  leaves at the end, costs steps by the logarithm of the count. */
export class TranscriptRowSums {
  private sizes = new Float64Array(64);
  /** `sums[at]`, `at` from 1: the units of the `at & -at` rows that end with row `at - 1`. */
  private sums = new Float64Array(65);
  private held = 0;

  get count(): number {
    return this.held;
  }

  get(index: number): number {
    return index < this.held ? this.sizes[index] : 0;
  }

  set(index: number, size: number): void {
    const change = unitsOf(size) - unitsOf(this.sizes[index]);
    this.sizes[index] = size;
    for (let at = index + 1; at <= this.held; at += at & -at) this.sums[at] += change;
  }

  push(size: number): void {
    const index = this.held;
    if (index === this.sizes.length) {
      const sizes = new Float64Array(index * 2);
      sizes.set(this.sizes);
      this.sizes = sizes;
      const sums = new Float64Array(index * 2 + 1);
      sums.set(this.sums);
      this.sums = sums;
    }
    this.sizes[index] = size;
    const at = index + 1;
    let sum = unitsOf(size);
    for (let under = index; under > at - (at & -at); under -= under & -under) sum += this.sums[under];
    this.sums[at] = sum;
    this.held = at;
  }

  /** Lets go of the rows from `count` on. A sum holds no row after its own, so those before it stand. */
  truncate(count: number): void {
    this.held = Math.min(this.held, count);
  }

  /** The sizes of the first `count` rows, summed. */
  before(count: number): number {
    let sum = 0;
    for (let at = Math.min(count, this.held); at > 0; at -= at & -at) sum += this.sums[at];
    return sum / UNITS_PER_PX;
  }
}
