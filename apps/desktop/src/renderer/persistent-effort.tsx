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

const TRACE_STEPS = 120;

/** The mark's poses as one mask image, 16px apart: the whole ∞ (its still pose), then the softer ∞ with one lit length
 *  per step round its path. The outline's edges stand on multiples of 4px (a 16 x 8 box): whole device pixels at 100, 125,
 *  150 and 200 %. The soft stroke holds 3:1 on the page and on a skin's chip. A stroke dash cannot animate on the
 *  compositor, so a stepped transform slides this strip behind the mark's box (14-live-activity.css), as the arcs' does
 *  (transcript-status.tsx). */
const TRACE_STRIP = (() => {
  const path =
    'd="M4 11.25C7.33 11.25 8.67 4.75 12 4.75A3.25 3.25 0 0 1 12 11.25C8.67 11.25 7.33 4.75 4 4.75A3.25 3.25 0 0 0 4 11.25Z"';
  const poses = Array.from(
    { length: TRACE_STEPS },
    (_, step) =>
      `<g transform="translate(${(step + 1) * 16} 0)"><path ${path} opacity=".7"/>` +
      `<path ${path} pathLength="${TRACE_STEPS}" stroke-dasharray="25 95" stroke-dashoffset="${-step}" stroke-linecap="round"/></g>`
  ).join('');
  const width = (TRACE_STEPS + 1) * 16;
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} 16" width="${width}" height="16" ` +
    `fill="none" stroke="#000" stroke-width="1.5" stroke-linejoin="round"><path ${path}/>${poses}</svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
})();
const TRACE_STRIP_STYLE = { maskImage: TRACE_STRIP, WebkitMaskImage: TRACE_STRIP };

export function PersistentGlyph() {
  return (
    <span className="persistent-glyph" aria-hidden="true">
      <span className="persistent-glyph-trace" style={TRACE_STRIP_STYLE} />
    </span>
  );
}

export function PersistentLabel({ label }: { label: string }) {
  return <span className="persistent-label">{label}</span>;
}
