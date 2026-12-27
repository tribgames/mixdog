/** A running turn with no counted progress for this long reads "quiet".
 *  Lenient on purpose: effort-mode models can think for minutes without a
 *  single semantic delta (stall-policy.mjs, the semantic-idle notes), so the
 *  cue stays neutral text; only the watchdog's own warn point escalates it. */
export const QUIET_PROGRESS_CUE_MS = 120_000;

/** Display parts of a quiet state at `now`: whole quiet minutes, and whether
 *  the silence reached the watchdog's warn point (`warnMs`, 0 = none). */
export function quietProgressParts(quiet, now, warnMs = 0) {
  const since = Number(quiet?.since) || 0;
  if (!since) return null;
  const quietMs = Math.max(0, now - since);
  if (quietMs < QUIET_PROGRESS_CUE_MS) return null;
  return {
    quietMs,
    minutes: Math.floor(quietMs / 60_000),
    wait: String(quiet.wait || ''),
    tool: typeof quiet.tool === 'string' ? quiet.tool : '',
    escalated: Number(warnMs) > 0 && quietMs >= Number(warnMs),
  };
}

const WAIT_TEXT = {
  provider: 'waiting on provider',
  thinking: 'model thinking',
  model: 'waiting on model',
  slot: 'waiting for a slot',
  cancel: 'stopping',
};

/** The TUI's lowercase English cue: `quiet for 2m · waiting on provider`. */
export function quietProgressLabel(parts) {
  if (!parts) return '';
  const wait = parts.wait === 'tool' ? `running ${parts.tool || 'a tool'}` : WAIT_TEXT[parts.wait] || '';
  return [`quiet for ${parts.minutes}m`, wait].filter(Boolean).join(' · ');
}
