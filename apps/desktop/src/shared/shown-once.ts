/** What the clients of a core show once between them, as its `desktop` config holds it. */
export interface ShownOnce {
  /** The highest version whose news were closed. */
  releaseSeen: string;
  /** Whether to take part in the shared statistics was answered, or put off. */
  statsAsked: true;
}

const FACTS: readonly string[] = ['releaseSeen', 'statsAsked'] satisfies (keyof ShownOnce)[];

export function shownOncePath(what: unknown): string {
  if (typeof what !== 'string' || !FACTS.includes(what)) throw new TypeError('This is not shown once.');
  return `desktop.${what}`;
}
