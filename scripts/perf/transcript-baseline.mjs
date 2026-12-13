// Frozen pre-optimization reference for differential tests and local probes.
// This is deliberately not imported by product code.
const text = (item) => {
  if (typeof item.text === 'string') return item.text;
  return item.text == null ? '' : String(item.text);
};
const ownsId = (item) => item.id !== undefined && item.id !== null;
const signature = (item) =>
  [item.kind, item.status, item.label, item.tone, item.verb, item.count, item.completedCount, item.detail]
    .map((value) => String(value ?? ''))
    .join('\u0001');

export function legacyAlignment(previous, incoming) {
  let best = null;
  for (let offset = 0; offset < previous.length; offset++) {
    const span = Math.min(previous.length - offset, incoming.length);
    let overlap = 0,
      idMatches = 0,
      strongMatches = 0;
    for (; overlap < span; overlap++) {
      const a = previous[offset + overlap],
        b = incoming[overlap];
      const at = text(a),
        bt = text(b);
      let kindCompatible = true;
      if (a.kind === 'tool') kindCompatible = String(a.name ?? '') === String(b.name ?? '');
      else if (a.kind === 'user' || a.kind === 'assistant') {
        kindCompatible = at === bt || (at.length > 0 && bt.length > 0 && (at.startsWith(bt) || bt.startsWith(at)));
      }
      const compatible = a.kind === b.kind && kindCompatible;
      if (a !== b && !compatible) break;
      if (ownsId(a) && ownsId(b) && String(a.id) === String(b.id)) idMatches++;
      if (
        a === b ||
        (a.kind === b.kind &&
          at === bt &&
          String(a.name ?? '') === String(b.name ?? '') &&
          signature(a) === signature(b))
      )
        strongMatches++;
    }
    if (!overlap || overlap !== span) continue;
    const candidate = {
      offset,
      overlap,
      idMatches,
      strongMatches,
      endsAtBaselineTail: offset + overlap === previous.length,
    };
    const rank = (item) => [
      item.overlap,
      item.idMatches,
      item.strongMatches,
      Number(item.endsAtBaselineTail),
      incoming.length < previous.length ? item.offset : -item.offset,
    ];
    const a = rank(candidate),
      b = best && rank(best);
    const different = b ? a.findIndex((value, index) => value !== b[index]) : -1;
    if (!best || (different >= 0 && a[different] > b[different])) best = candidate;
  }
  return best;
}
