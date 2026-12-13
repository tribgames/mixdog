/** The effort value of persistent reasoning: offered by the core only where the route's model takes it. */
export const PERSISTENT_EFFORT = 'persistent';

export function isPersistentEffort(effort: string | null | undefined): boolean {
  return (
    String(effort || '')
      .trim()
      .toLowerCase() === PERSISTENT_EFFORT
  );
}

export function offersPersistent(values: ReadonlyArray<string> | undefined): boolean {
  return (values || []).some(isPersistentEffort);
}

/** A route picker's effort as it stands: the values it offers, the level chosen and whether Auto replaces it. */
export type RouteEffortState = { values: string[]; effort: string; autoOn: boolean };

/** Persistent is what the route runs with: chosen, and not replaced by Auto. */
export function persistentInEffect(state: RouteEffortState | null): boolean {
  return Boolean(state) && !state?.autoOn && isPersistentEffort(state?.effort);
}

export function PersistentGlyph({ trace = false }: { trace?: boolean }) {
  const path = 'M8 8C9.6 5.4 14.5 5.2 14.5 8S9.6 10.6 8 8C6.4 10.6 1.5 10.8 1.5 8S6.4 5.4 8 8Z';
  return (
    <svg
      className="persistent-glyph"
      viewBox="0 0 16 16"
      width="16"
      height="16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d={path} opacity={trace ? 0.35 : undefined} />
      {trace && <path className="persistent-glyph-trace" d={path} pathLength={48} strokeLinecap="round" />}
    </svg>
  );
}

/** The Persistent effort as the route names it: the ∞ and its label in the Persistent tone. */
export function PersistentLabel({ label }: { label: string }) {
  return (
    <span className="persistent-label">
      <PersistentGlyph />
      {label}
    </span>
  );
}
