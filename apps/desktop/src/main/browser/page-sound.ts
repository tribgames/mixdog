/** Whose sound a page makes. On screen every page sounds. Out of sight only a
 *  person's does: `theirs`, all it plays; `kept`, once an agent or a phone took
 *  the page over, what the person had playing and nothing after it. */
type Ownership = 'theirs' | 'kept';

export function createPageSound<T extends { isCurrentlyAudible(): boolean }>(isOnScreen: (guest: T) => boolean) {
  const owned = new WeakMap<T, Ownership>();
  /** Pages the person has had before them: none opened behind sounds until then. */
  const seen = new WeakSet<T>();
  const forAgent = new WeakSet<T>();
  /** Media elements playing in the document. */
  const playing = new WeakMap<T, number>();
  /** Pages whose document has sounded: its media still playing is sound, in a quiet passage too. */
  const sounded = new WeakSet<T>();

  const sounding = (guest: T): boolean =>
    guest.isCurrentlyAudible() || (sounded.has(guest) && (playing.get(guest) ?? 0) > 0);

  /** What was kept is over; false when nothing was. */
  const endKept = (guest: T): boolean => owned.get(guest) === 'kept' && owned.delete(guest);

  return {
    allowed(guest: T): boolean {
      if (isOnScreen(guest)) {
        seen.add(guest);
        return true;
      }
      return owned.has(guest) && seen.has(guest);
    },
    isPersons: (guest: T): boolean => owned.get(guest) === 'theirs',
    opensForAgent: (guest: T): void => void forAgent.add(guest),
    /** False when it was the agent's own address the pane opened. */
    take(guest: T, opens: boolean): boolean {
      if (forAgent.delete(guest) && opens) return false;
      owned.set(guest, 'theirs');
      return true;
    },
    leave(guest: T): void {
      if (!owned.has(guest)) return;
      if (sounding(guest)) owned.set(guest, 'kept');
      else owned.delete(guest);
    },
    /** Media of the page started or stopped; true when what was kept is over by it. */
    played(guest: T, change: 1 | -1): boolean {
      const before = playing.get(guest) ?? 0;
      playing.set(guest, Math.max(0, before + change));
      // Media that stopped is still told as heard for a moment, in which the next may start.
      return (change > 0 ? before === 0 : !sounding(guest)) && endKept(guest);
    },
    /** The page is heard, or no more; true when what was kept is over by it. */
    heard(guest: T): boolean {
      if (guest.isCurrentlyAudible()) sounded.add(guest);
      return !sounding(guest) && endKept(guest);
    },
    newDocument(guest: T): void {
      playing.delete(guest);
      sounded.delete(guest);
      endKept(guest);
    },
  };
}
